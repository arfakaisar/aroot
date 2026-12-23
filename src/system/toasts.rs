//! Notification takeover (vault: Notification Takeover, ADR-023): every app's toast shown as
//! an Aroot banner and listed in Aroot's Notification Center, with Windows' own banners off.
//!
//! The pipeline:
//! - `aroot-notify.exe` (the helper, `src/bin/aroot-notify.rs`) runs with Aroot's package
//!   identity (`identity`), listens with `UserNotificationListener` and sends each toast here
//!   (`WM_COPYDATA` to the message-only window "arootToasts"); this module queues it and posts
//!   `WM_APP_NOTIFY`/`NOTIFY_TOASTS` to the app, which shows the banner (`app::notify_glue`).
//! - Windows' banners: per app `ShowBanner=0` under `HKCU\...\Notifications\Settings\<AUMID>`
//!   (the toasts stay in Windows' notification center, which is what the listener reads). Every
//!   value is saved to `notify-backup.json` before it is first written, and turning the
//!   takeover off (also `--restore-shell` and the uninstaller) writes them back exactly.
//!
//! Safety: event-driven only. The helper sleeps until Windows raises `NotificationChanged`;
//! nothing here polls. Aroot launches the helper and nothing else (it has the identity; Aroot
//! does not). In game mode toasts only go into the list (`notify_glue`), as tray balloons do.

use std::cell::{Cell, RefCell};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{RegisterWaitForSingleObject, UnregisterWaitEx, INFINITE, WT_EXECUTEINWAITTHREAD, WT_EXECUTEONLYONCE};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::identity;
use super::backup;
use super::reg::{self, Data, Entry};
pub use super::toast_wire::Toast;
use super::toast_wire as wire;
use crate::util::{log, wide};

/// Windows' per-app notification settings (HKCU).
pub const SETTINGS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings";
const SHOW_BANNER: &str = "ShowBanner";

// ---------------------------------------------------------------- state for the UI

/// What the helper last said.
#[derive(Clone, Debug, PartialEq)]
pub enum Helper {
    Stopped,
    Starting,
    /// Listening: every toast reaches Aroot.
    Listening,
    /// The package isn't registered for this folder (`aroot --identity install`).
    NoIdentity,
    /// Notification access is not granted ("denied" / "unspecified": Settings > Privacy &
    /// security > Notifications).
    Access(String),
    Failed(String),
}

/// The takeover as Settings shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct TakeoverState {
    /// The switch (config `notify_takeover`).
    pub on: bool,
    /// Turning it on or off is running (identity, consent prompt, banners).
    pub busy: bool,
    pub helper: Helper,
    /// Windows' banners are off for some apps (a backup to restore exists).
    pub banners_off: bool,
    /// The last error from turning it on, if any.
    pub error: Option<String>,
}

static ON: AtomicBool = AtomicBool::new(false);
/// How many `set_takeover` calls are running or waiting (on and off overlap otherwise).
static BUSY: AtomicU32 = AtomicU32::new(0);
static HELPER_STATE: Mutex<Option<Helper>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<String>> = Mutex::new(None);

/// The takeover's state (cheap: no process, no registry; for the Settings switch).
pub fn takeover_state() -> TakeoverState {
    TakeoverState {
        on: ON.load(Ordering::Relaxed),
        busy: BUSY.load(Ordering::Relaxed) != 0,
        helper: HELPER_STATE.lock().ok().and_then(|h| h.clone()).unwrap_or(Helper::Stopped),
        banners_off: backup_path().exists(),
        error: LAST_ERROR.lock().ok().and_then(|e| e.clone()),
    }
}

/// The app tells what config says (start, and after the switch changed).
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

fn set_helper(h: Helper) {
    if let Ok(mut s) = HELPER_STATE.lock() {
        *s = Some(h);
    }
}

/// Turn the takeover on or off for this user. Blocks (identity install with its one-time UAC
/// prompt, Windows' consent prompt for notification access): call it from a worker or the
/// CLI, never the UI thread. The app (`notify_glue`) then starts or stops the helper and saves
/// `notify_takeover`.
///
/// On: package identity → notification access → `ShowBanner=0` for every app Windows knows.
/// Off: Windows' banners back exactly as they were. The identity stays registered (turning it
/// on again asks nothing); the uninstaller removes it.
pub fn set_takeover(on: bool) -> std::result::Result<String, String> {
    // One at a time: both directions read and write the same backup.
    static ONE: Mutex<()> = Mutex::new(());
    BUSY.fetch_add(1, Ordering::Relaxed);
    let r = {
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            turn_on()
        } else {
            turn_off()
        }
    };
    BUSY.fetch_sub(1, Ordering::Relaxed);
    if let Ok(mut e) = LAST_ERROR.lock() {
        *e = r.as_ref().err().cloned();
    }
    match &r {
        Ok(m) => log(&format!("notification takeover {}: {m}", if on { "on" } else { "off" })),
        Err(e) => log(&format!("notification takeover {}: FAILED {e}", if on { "on" } else { "off" })),
    }
    r
}

fn turn_on() -> std::result::Result<String, String> {
    let helper = identity::helper_path().filter(|p| p.exists()).ok_or(format!("{} is missing next to aroot.exe", identity::EXE))?;
    let id = identity::install()?;
    let access = run_helper(&helper, &["--request-access"])?;
    if !access.lines().any(|l| l.trim() == "access=allowed") {
        return Err(no_access(&access.trim().replace('\n', ", ")));
    }
    let apps = apps_in(SETTINGS);
    let n = banners_off_at(SETTINGS, &apps, &backup_path())?;
    Ok(format!("{id}; access allowed; Windows' banners off for {n} app(s)"))
}

fn no_access(what: &str) -> String {
    format!("notification access not granted ({what}); allow Aroot in Settings > Privacy & security > Notifications")
}

fn turn_off() -> std::result::Result<String, String> {
    if restore_banners() {
        Ok("Windows' banners restored".into())
    } else {
        Err(format!("some values could not be written back; {} is kept", backup_path().display()))
    }
}

/// Run the helper with `args` and return what it printed (it waits for the user at the
/// consent prompt; no window of ours is involved).
fn run_helper(exe: &Path, args: &[&str]) -> std::result::Result<String, String> {
    let out = std::process::Command::new(exe).args(args).output().map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What `aroot --notify-takeover status` prints.
pub fn status_text(on: bool) -> String {
    let mut s = format!("notify_takeover={}\nbanners_off={}\n", if on { "on" } else { "off" }, backup_path().exists());
    s.push_str(&identity::status_text());
    if let Some(h) = identity::helper_path().filter(|p| p.exists()) {
        if let Ok(out) = run_helper(&h, &["--status"]) {
            s.push_str(&format!("helper_{}\n", out.trim().replace('\n', "\nhelper_")));
        }
    }
    s
}

// ---------------------------------------------------------------- Windows' banners

fn backup_path() -> PathBuf {
    crate::config::dir().join("notify-backup.json")
}

/// The app ids under `base` (HKCU): every app Windows keeps notification settings for.
pub fn apps_in(base: &str) -> Vec<String> {
    reg::subkeys(HKEY_CURRENT_USER, base)
}

/// Missing file = nothing saved; a file that can't be read is an error (never overwritten).
fn load_backup(path: &Path) -> std::result::Result<Vec<Entry>, String> {
    backup::load(path, backup::parse_values).map(Option::unwrap_or_default)
}

/// `ShowBanner=0` for each app in `aumids` under `base`. Each value is saved to `file` before
/// it is first written (values saved earlier are kept: the backup always holds what Windows
/// had before Aroot). Returns how many apps were written.
pub fn banners_off_at(base: &str, aumids: &[String], file: &Path) -> std::result::Result<usize, String> {
    let mut saved = load_backup(file)?;
    let mut keys: Vec<String> = aumids.iter().filter(|a| !a.is_empty() && !a.contains('\\')).map(|a| format!("{base}\\{a}")).collect();
    let before = saved.len();
    // An app whose value can't be read is left alone (a backup of "missing" would delete it).
    keys.retain(|k| {
        if saved.iter().any(|e| e.key.eq_ignore_ascii_case(k) && e.name == SHOW_BANNER) {
            return true;
        }
        match reg::read_exact(k, SHOW_BANNER) {
            Ok(data) => {
                saved.push(Entry { key: k.clone(), name: SHOW_BANNER.into(), data });
                true
            }
            Err(e) => {
                log(&format!("notification takeover: {k}\\{SHOW_BANNER} could not be read ({}); left as it is", e.0));
                false
            }
        }
    });
    if saved.len() != before {
        backup::save(file, &backup::render_values(&saved))?;
    }
    let mut n = 0;
    for k in &keys {
        if reg::write(&Entry { key: k.clone(), name: SHOW_BANNER.into(), data: Data::Dword(0) }) {
            n += 1;
        }
    }
    Ok(n)
}

/// Write every saved value back (a value that did not exist goes again); the backup goes once
/// all are written. false = something could not be written (the backup stays).
pub fn restore_at(file: &Path) -> bool {
    let saved = match load_backup(file) {
        Ok(s) => s,
        Err(e) => {
            log(&format!("notification takeover: {e}"));
            return false;
        }
    };
    let ok = saved.iter().fold(true, |ok, e| reg::write(e) & ok);
    if ok {
        let _ = backup::remove(file);
    }
    ok
}

/// Windows' banners as they were before the takeover (turn-off, `--restore-shell`, uninstall).
pub fn restore_banners() -> bool {
    restore_at(&backup_path())
}

thread_local! {
    /// Apps whose banners are off already this session (a toast doesn't re-read the backup).
    static DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// A toast from an app Windows did not list when the takeover was turned on: its banners go
/// off too (its first toast already had Windows' banner; the next ones won't).
pub fn banners_off_for(aumid: &str) {
    if !ON.load(Ordering::Relaxed) || DONE.with(|d| d.borrow().iter().any(|a| a == aumid)) {
        return;
    }
    DONE.with(|d| d.borrow_mut().push(aumid.to_string()));
    if let Err(e) = banners_off_at(SETTINGS, &[aumid.to_string()], &backup_path()) {
        log(&format!("notification takeover: {aumid}: {e}"));
    }
}

// ---------------------------------------------------------------- the helper process

/// What the helper sent.
#[derive(Debug)]
pub enum Event {
    Added(Toast),
    Removed(u32),
}

thread_local! {
    static QUEUE: RefCell<Vec<Event>> = const { RefCell::new(Vec::new()) };
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    static CHILD: RefCell<Option<Running>> = const { RefCell::new(None) };
}

/// The app's control window (what `WM_APP_NOTIFY` is posted to).
static CTRL: AtomicIsize = AtomicIsize::new(0);

/// The helper, and Windows' own wait for its end (`NOTIFY_HELPER_GONE`; no thread of ours).
struct Running {
    child: std::process::Child,
    wait: HANDLE,
}

impl Running {
    fn new(child: std::process::Child) -> Running {
        let mut wait = HANDLE::default();
        let r = unsafe { RegisterWaitForSingleObject(&mut wait, HANDLE(child.as_raw_handle()), Some(ended), Some(child.id() as usize as *const _), INFINITE, WT_EXECUTEINWAITTHREAD | WT_EXECUTEONLYONCE) };
        if let Err(e) = r {
            log(&format!("notification takeover: the helper's end won't be noticed: {e}"));
        }
        Running { child, wait }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if !self.wait.is_invalid() {
            // Waits for a callback under way (it only posts a message).
            unsafe {
                let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            }
        }
    }
}

unsafe extern "system" fn ended(pid: *mut core::ffi::c_void, _timeout: bool) {
    let ctrl = HWND(CTRL.load(Ordering::Relaxed) as *mut _);
    let _ = PostMessageW(Some(ctrl), crate::ui::notify::WM_APP_NOTIFY, WPARAM(NOTIFY_HELPER_GONE), LPARAM(pid as isize));
}

/// The helper's process id (only its messages are taken).
static HELPER_PID: AtomicU32 = AtomicU32::new(0);
/// This helper's token (`toast_wire::seal`): given on its command line, in front of every
/// message either side sends.
static TOKEN: AtomicU64 = AtomicU64::new(0);

/// A fresh random token (the standard library's hash keys come from the OS's random source).
fn new_token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.finish() | 1
}

/// wParam of `WM_APP_NOTIFY` when the helper sent something (`take_events`).
pub const NOTIFY_TOASTS: usize = 20;

/// wParam of `WM_APP_NOTIFY` when a helper ended (lParam = its process id, for `helper_ended`).
pub const NOTIFY_HELPER_GONE: usize = 23;

pub fn take_events() -> Vec<Event> {
    QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut()))
}

/// Start the helper (once; the takeover is on). `ctrl` = the app's control window. false = it can't
/// be started (`why_not`).
pub fn start(ctrl: HWND) -> bool {
    let running = CHILD.with(|c| c.borrow_mut().as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None))));
    if running {
        return true;
    }
    CTRL.store(ctrl.0 as isize, Ordering::Relaxed);
    let win = WINDOW.with(|w| {
        if w.get() == 0 {
            w.set(create_window().0 as isize);
        }
        w.get()
    });
    let Some(exe) = identity::helper_path().filter(|p| p.exists()) else {
        set_helper(Helper::Failed(format!("{} is missing", identity::EXE)));
        log(&format!("notification takeover: {} is missing next to aroot.exe", identity::EXE));
        return false;
    };
    set_helper(Helper::Starting);
    let token = new_token();
    TOKEN.store(token, Ordering::Relaxed);
    match std::process::Command::new(&exe).args(["--listen", &win.to_string(), &std::process::id().to_string(), &format!("{token:x}")]).spawn() {
        Ok(ch) => {
            HELPER_PID.store(ch.id(), Ordering::Relaxed);
            CHILD.with(|c| *c.borrow_mut() = Some(Running::new(ch)));
            true
        }
        Err(e) => {
            set_helper(Helper::Failed(e.to_string()));
            log(&format!("notification takeover: cannot start the helper: {e}"));
            false
        }
    }
}

/// `NOTIFY_HELPER_GONE`: the helper `pid` ended. true = it was the one in use (not one stopped by
/// `stop`), and `why_not` says why it ended.
pub fn helper_ended(pid: isize) -> bool {
    if pid == 0 || pid != HELPER_PID.load(Ordering::Relaxed) as isize {
        return false;
    }
    CHILD.with(|c| c.borrow_mut().take());
    HELPER_PID.store(0, Ordering::Relaxed);
    if matches!(takeover_state().helper, Helper::Stopped | Helper::Starting | Helper::Listening) {
        set_helper(Helper::Failed("the notification helper ended".into()));
    }
    true
}

/// Why no helper runs, for the switch in Settings.
pub fn why_not() -> String {
    match takeover_state().helper {
        Helper::Access(a) => no_access(&a),
        Helper::NoIdentity => "Aroot's package isn't registered for this folder".into(),
        Helper::Failed(e) => e,
        _ => "the notification helper doesn't run".into(),
    }
}

/// The helper's window, by its process (an older one may still be on its way out).
fn helper_window() -> Option<HWND> {
    let pid = HELPER_PID.load(Ordering::Relaxed);
    let class = HSTRING::from(wire::HELPER_CLASS);
    let mut last = None;
    unsafe {
        while let Ok(h) = FindWindowExW(Some(HWND_MESSAGE), last, &class, None) {
            let mut p = 0u32;
            GetWindowThreadProcessId(h, Some(&mut p));
            if pid != 0 && p == pid {
                return Some(h);
            }
            last = Some(h);
        }
    }
    None
}

/// Stop the helper (takeover off, quit). It also ends by itself when Aroot does.
pub fn stop() {
    if let Some(h) = helper_window() {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    CHILD.with(|c| c.borrow_mut().take());
    HELPER_PID.store(0, Ordering::Relaxed);
    set_helper(Helper::Stopped);
}

/// Take these toasts out of Windows' notification center (the user dismissed or opened ours).
/// On a worker: the helper may be reading Windows' list for some seconds, and sends to our thread
/// meanwhile.
pub fn remove_toasts(ids: Vec<u32>) {
    static LANE: super::Serial = super::Serial::new("aroot-toast-remove", false);
    if ids.is_empty() {
        return;
    }
    let me = WINDOW.with(|w| w.get());
    LANE.run(move || unsafe {
        let Some(h) = helper_window() else { return };
        for ids in ids.chunks(wire::IDS_MAX) {
            let mut bytes = wire::seal(TOKEN.load(Ordering::Relaxed), &wire::encode_ids(ids));
            let cds = COPYDATASTRUCT { dwData: wire::TAG_REMOVE, cbData: bytes.len() as u32, lpData: bytes.as_mut_ptr() as *mut _ };
            let mut res = 0usize;
            if SendMessageTimeoutW(h, WM_COPYDATA, WPARAM(me as usize), LPARAM(&cds as *const _ as isize), SMTO_NORMAL, 15_000, Some(&mut res)).0 == 0 {
                log(&format!("notification takeover: {} toast(s) stay in Windows' center, the helper didn't answer", ids.len()));
                return;
            }
        }
    });
}

fn create_window() -> HWND {
    let class = wide(wire::AROOT_CLASS);
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
        RegisterClassExW(&wc);
        CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), w!("aroot.toasts"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None).unwrap_or_default()
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg != WM_COPYDATA {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(cds) = (lp.0 as *const COPYDATASTRUCT).as_ref() else { return LRESULT(0) };
    if cds.lpData.is_null() || cds.cbData > 64 << 10 {
        return LRESULT(0);
    }
    // Only the helper Aroot started may send toasts: its window, and its token in front.
    let mut pid = 0u32;
    GetWindowThreadProcessId(HWND(wp.0 as *mut _), Some(&mut pid));
    if pid == 0 || pid != HELPER_PID.load(Ordering::Relaxed) {
        return LRESULT(0);
    }
    let sealed = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
    let Some(bytes) = wire::unseal(TOKEN.load(Ordering::Relaxed), sealed) else { return LRESULT(0) };
    let ev = match cds.dwData {
        wire::TAG_ADDED => wire::decode_toast(bytes).map(Event::Added),
        wire::TAG_REMOVED => wire::decode_id(bytes).map(Event::Removed),
        wire::TAG_STATE => {
            let s = String::from_utf8_lossy(bytes).into_owned();
            log(&format!("notification helper: {s}"));
            // "toast …" is a note about one toast, not a state change.
            if !s.starts_with("toast ") {
                set_helper(match s.as_str() {
                    s if s.starts_with("listening") => Helper::Listening,
                    "no-identity" => Helper::NoIdentity,
                    a if a.starts_with("access=") => Helper::Access(a["access=".len()..].to_string()),
                    e => Helper::Failed(e.to_string()),
                });
            }
            None
        }
        _ => None,
    };
    if let Some(ev) = ev {
        QUEUE.with(|q| q.borrow_mut().push(ev));
        let ctrl = HWND(CTRL.load(Ordering::Relaxed) as *mut _);
        let _ = PostMessageW(Some(ctrl), crate::ui::notify::WM_APP_NOTIFY, WPARAM(NOTIFY_TOASTS), LPARAM(0));
    }
    LRESULT(1)
}

/// Open the app a toast came from (its own launch arguments are not readable: the app opens
/// as from Start). On a worker: an app may take a moment to start.
pub fn launch(aumid: String) {
    let _ = super::spawn_com("aroot-toast-open", true, move || unsafe {
        use windows::Win32::System::Com::*;
        use windows::Win32::UI::Shell::*;
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let packaged = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
            .and_then(|m| m.ActivateApplication(&HSTRING::from(aumid.as_str()), PCWSTR::null(), AO_NONE));
        if packaged.is_err() {
            // A desktop app's AUMID (from its Start shortcut): the shell's Apps folder opens it.
            let target = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
            let r = ShellExecuteW(None, w!("open"), &target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
            if r.0 as isize <= 32 {
                log(&format!("notification: cannot open {aumid}"));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throwaway tree under HKCU\Software\Aroot-test, deleted again.
    struct TestKey(String);
    impl Drop for TestKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(self.0.as_str()));
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, w!("Software\\Aroot-test"));
            }
        }
    }

    #[test]
    fn banners_go_off_and_come_back_exactly() {
        let base = format!("Software\\Aroot-test\\notify-{}", std::process::id());
        let _guard = TestKey(base.clone());
        let key = |a: &str| format!("{base}\\{a}");
        let set = |a: &str, name: &str, d: Data| assert!(reg::write(&Entry { key: key(a), name: name.into(), data: d }));
        set("App.One", SHOW_BANNER, Data::Dword(1));
        set("App.Two", "Enabled", Data::Dword(1)); // no ShowBanner at all
        set("App.Three", SHOW_BANNER, Data::Dword(0));
        let backup = std::env::temp_dir().join(format!("aroot-notify-backup-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&backup);

        let apps = apps_in(&base);
        assert_eq!(apps.len(), 3);
        assert_eq!(banners_off_at(&base, &apps, &backup).unwrap(), 3);
        for a in ["App.One", "App.Two", "App.Three"] {
            assert_eq!(reg::read(&key(a), SHOW_BANNER), Data::Dword(0), "{a}");
        }
        // A later app, and a second pass: the first saved values stay.
        set("App.One", SHOW_BANNER, Data::Dword(0));
        assert_eq!(banners_off_at(&base, &["App.Four".to_string(), "App.One".to_string()], &backup).unwrap(), 2);
        let saved = load_backup(&backup).unwrap();
        assert_eq!(saved.len(), 4);
        assert_eq!(saved.iter().find(|e| e.key == key("App.One")).unwrap().data, Data::Dword(1));

        assert!(restore_at(&backup));
        assert!(!backup.exists());
        assert_eq!(reg::read(&key("App.One"), SHOW_BANNER), Data::Dword(1));
        assert_eq!(reg::read(&key("App.Two"), SHOW_BANNER), Data::None);
        assert_eq!(reg::read(&key("App.Two"), "Enabled"), Data::Dword(1));
        assert_eq!(reg::read(&key("App.Three"), SHOW_BANNER), Data::Dword(0));
        assert_eq!(reg::read(&key("App.Four"), SHOW_BANNER), Data::None);
        // Nothing to restore: fine.
        assert!(restore_at(&backup));
    }

    #[test]
    fn odd_app_ids_are_skipped() {
        let backup = std::env::temp_dir().join(format!("aroot-notify-backup-skip-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&backup);
        assert_eq!(banners_off_at("Software\\Aroot-test\\none", &["".to_string(), "a\\b".to_string()], &backup).unwrap(), 0);
        assert!(!backup.exists());
    }
}
