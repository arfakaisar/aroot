//! Shell mode (ADR-022): Aroot either runs beside Explorer (**Companion**, the default) or is the
//! user's Windows shell (**Shell**, opt-in, experimental "Lite"). The mode is picked once at start
//! and never changes while Aroot runs; everything that differs between the two asks `is_shell()`.
//!
//! Shell-only services (all here, behind the mode flag):
//!  - `services`: the shell and taskman windows, minimized windows hidden (`ARW_HIDE`), the work
//!    area per monitor, the `ShellDesktopSwitchEvent` signal.
//!  - `startup`: the Run / RunOnce / Startup-folder runner (once per logon, honours
//!    `StartupApproved`, never starts a listed game).
//!  - `hotkeys`: the Win+ keys Explorer owns in companion mode (and, in companion mode, the
//!    ones "Take over Windows" freed: `takeover`, ADR-023).
//!  - `tray`: answers to icon-rect and AppBar calls nobody else answers without Explorer.
//!  - Switching and the way back: HKCU `Winlogon\Shell`, the crash counter, `--restore-shell`,
//!    Explorer started on a crash so a session is never left without a shell.
//!
//! Safety (vault: Game and Anti-cheat Safety): nothing here injects, hooks globally or opens a
//! game's process. No timers while idle: the crash counter clears itself once, 60 s after start.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::reg;
use crate::util::log;

#[cfg(aroot_dev)]
pub mod dry;
pub mod hotkeys;
pub mod services;
pub mod startup;
pub mod takeover;
pub mod tray;

#[allow(unused_imports)] // for the desktop window component: `crate::shell::set_desktop_hwnd`
pub use services::set_desktop_hwnd;

/// How Aroot runs this session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellMode {
    /// Beside Explorer (Explorer is the shell): everything as before ADR-022.
    Companion,
    /// Aroot is the shell: Explorer only opens folder windows.
    Shell,
}

static MODE: AtomicU8 = AtomicU8::new(0);

/// The mode picked at start (Companion until `detect` ran).
pub fn mode() -> ShellMode {
    if MODE.load(Ordering::Relaxed) == 1 {
        ShellMode::Shell
    } else {
        ShellMode::Companion
    }
}

/// Aroot is the Windows shell this session.
pub fn is_shell() -> bool {
    mode() == ShellMode::Shell
}

fn set_mode(m: ShellMode) {
    MODE.store(if m == ShellMode::Shell { 1 } else { 0 }, Ordering::Relaxed);
}

/// Posted to the app's control window: wParam = one of the `OP_*` below.
pub const WM_APP_SHELL: u32 = WM_APP + 170;
/// Open Aroot's Settings (a `ms-settings:` link was asked for: the Settings app needs Explorer).
pub const OP_SETTINGS: usize = 1;
/// The taskman window got SC_TASKLIST (lone Win / Ctrl+Esc): Spotlight.
pub const OP_TASKLIST: usize = 2;
/// "Restart with Explorer" was confirmed (Apple menu, shell mode).
pub const OP_TO_EXPLORER: usize = 3;
/// `aroot --takeover on|off` (ADR-023): the running instance turns "Take over Windows" on / off.
pub const OP_TAKEOVER_ON: usize = 4;
pub const OP_TAKEOVER_OFF: usize = 5;
/// A "Take over Windows" change finished on its worker (lParam: what was asked and how it ended).
pub const OP_TAKEOVER_DONE: usize = 6;

// ---------------------------------------------------------------- mode detection

/// What the start-up check saw (also printed by `--shell-dry`).
#[derive(Clone, Debug)]
pub struct Detect {
    /// `GetShellWindow()` returned a window.
    pub shell_window: bool,
    /// A `Shell_TrayWnd` / `Progman` of another process exists (Explorer or another shell runs).
    pub other_shell: bool,
    /// The program Winlogon starts as the shell for this user (HKCU, else HKLM).
    pub configured: String,
    /// `--shell` / `--noshell`.
    #[cfg_attr(not(aroot_dev), allow(dead_code))]
    pub forced: Option<ShellMode>,
    pub result: ShellMode,
    pub reason: &'static str,
}

/// The decision itself (pure: unit tested). Shell mode only when nothing else is the shell and
/// Winlogon was not told to start Explorer: right after an Explorer crash there is no shell window
/// for a moment either, and Aroot must not take over then.
pub fn decide(shell_window: bool, other_shell: bool, configured_is_explorer: bool, forced: Option<ShellMode>) -> (ShellMode, &'static str) {
    if let Some(m) = forced {
        return (m, if m == ShellMode::Shell { "--shell" } else { "--noshell" });
    }
    if shell_window {
        return (ShellMode::Companion, "a shell window exists");
    }
    if other_shell {
        return (ShellMode::Companion, "another shell's taskbar or desktop exists");
    }
    if configured_is_explorer {
        return (ShellMode::Companion, "Winlogon starts Explorer (it may be restarting)");
    }
    (ShellMode::Shell, "no shell runs and Winlogon starts another program")
}

/// Is a `Shell_TrayWnd` or `Progman` window owned by another process?
pub fn other_shell_windows() -> bool {
    let me = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    [w!("Shell_TrayWnd"), w!("Progman")].into_iter().any(|class| {
        let mut after: Option<HWND> = None;
        loop {
            let h = unsafe { FindWindowExW(None, after, class, None) }.unwrap_or_default();
            if h.is_invalid() {
                return false;
            }
            if crate::system::sysinfo::window_pid(h) != me {
                return true;
            }
            after = Some(h);
        }
    })
}

/// Look at the session and pick the mode. Called once in `main`, after the single-instance check
/// (a previous instance handing over is gone by then).
pub fn detect(args: &[String]) -> Detect {
    let forced = if args.iter().any(|a| a == "--noshell") {
        Some(ShellMode::Companion)
    } else if args.iter().any(|a| a == "--shell") {
        Some(ShellMode::Shell)
    } else {
        None
    };
    let shell_window = !unsafe { GetShellWindow() }.is_invalid();
    let other_shell = other_shell_windows();
    let configured = configured_shell();
    let (result, reason) = decide(shell_window, other_shell, is_explorer_command(&configured), forced);
    Detect { shell_window, other_shell, configured, forced, result, reason }
}

/// Pick the mode for this run and set it up (main thread, before the app starts). Shell mode:
/// the crash counter first (a third failed start goes back to Explorer), then the shell window,
/// so folder windows opened from now on never make Explorer the shell.
pub fn init(args: &[String]) {
    let d = detect(args);
    log(&format!(
        "shell mode: {:?} ({}; shell window {}, other shell {}, configured \"{}\")",
        d.result, d.reason, d.shell_window, d.other_shell, d.configured
    ));
    if d.result != ShellMode::Shell {
        return;
    }
    if d.shell_window || d.other_shell {
        log("shell mode: forced with --shell while another shell runs: a test only (Win+ keys and the shell window stay with it)");
    }
    if crash_counter_start() {
        // Back to Explorer for good; this run goes on beside it.
        log("shell mode: three starts in a row did not get ready; Winlogon\\Shell removed, Explorer started");
        return;
    }
    set_mode(ShellMode::Shell);
    services::early_start();
}

// ---------------------------------------------------------------- Winlogon\Shell

const WINLOGON: &str = "Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon";

/// HKCU `Winlogon\Shell` (this user's own shell), if set.
pub fn user_shell_value() -> Option<String> {
    reg::text(HKEY_CURRENT_USER, WINLOGON, "Shell").filter(|s| !s.trim().is_empty())
}

/// The program Winlogon starts as this user's shell: HKCU first, else HKLM (normally explorer.exe).
pub fn configured_shell() -> String {
    user_shell_value()
        .or_else(|| reg::text(HKEY_LOCAL_MACHINE, WINLOGON, "Shell"))
        .unwrap_or_else(|| "explorer.exe".into())
}

/// The program of a command line: `"C:\a b\x.exe" args`, `C:\x.exe args`, or the first word.
fn program_of(cmd: &str) -> String {
    startup::split_command(cmd).0
}

fn base_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or("").trim().to_lowercase()
}

/// Does this shell command start Explorer? (An empty value means Explorer too.)
pub fn is_explorer_command(cmd: &str) -> bool {
    let p = base_name(&program_of(cmd));
    p.is_empty() || p == "explorer.exe" || p == "explorer"
}

/// Does this shell command start an Aroot exe?
pub fn is_aroot_command(cmd: &str) -> bool {
    base_name(&program_of(cmd)) == "aroot.exe"
}

/// Where `scripts/install.ps1` puts Aroot (the shell value always points there, never at a
/// build folder that a rebuild can break).
pub fn installed_exe() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(std::path::Path::new(&base).join("Programs\\aroot\\aroot.exe"))
}

/// Settings > General > "Use Aroot as the Windows shell": on = HKCU `Winlogon\Shell` starts Aroot.
pub fn shell_setting_on() -> bool {
    user_shell_value().is_some_and(|v| is_aroot_command(&v))
}

/// The value the switch writes: the installed exe, quoted (pure: unit tested).
pub fn shell_value_for(exe: &std::path::Path) -> String {
    format!("\"{}\"", exe.display())
}

/// Write HKCU `Winlogon\Shell` = the installed Aroot. false = not installed or not written.
pub fn enable_shell_setting() -> bool {
    let Some(exe) = installed_exe().filter(|p| p.exists()) else {
        log("shell mode: Aroot is not installed in %LOCALAPPDATA%\\Programs\\aroot; nothing written");
        return false;
    };
    let ok = reg::write_in(HKEY_CURRENT_USER, WINLOGON, "Shell", &reg::Data::Sz(shell_value_for(&exe)));
    log(&format!("shell mode: Winlogon\\Shell {}", if ok { "set to Aroot (from the next sign-in)" } else { "could not be written" }));
    ok
}

/// Delete HKCU `Winlogon\Shell` if it starts Aroot (another program's value is left alone).
/// true = no Aroot value is left.
pub fn disable_shell_setting() -> bool {
    match user_shell_value() {
        Some(v) if is_aroot_command(&v) => {
            let ok = reg::write_in(HKEY_CURRENT_USER, WINLOGON, "Shell", &reg::Data::None);
            log(&format!("shell mode: Winlogon\\Shell {}", if ok { "removed (Explorer from the next sign-in)" } else { "could not be removed" }));
            ok
        }
        Some(v) => {
            log(&format!("shell mode: Winlogon\\Shell is \"{v}\" (not Aroot): left as it is"));
            true
        }
        None => true,
    }
}

/// What the Settings row showed (the row left System Settings with ADR-023; kept for `--shell`).
#[allow(dead_code)]
pub struct SettingState {
    pub on: bool,
    pub enabled: bool,
    pub note: &'static str,
}

#[allow(dead_code)]
pub fn setting_state() -> SettingState {
    let on = shell_setting_on();
    let installed = installed_exe().is_some_and(|p| p.exists());
    let note = if !installed && !on {
        "Install Aroot first (scripts\\install.ps1)"
    } else if on != is_shell() {
        "Takes effect at the next sign-in"
    } else {
        "The Settings app, Store apps and Windows notifications stop working"
    };
    SettingState { on, enabled: installed || on, note }
}

// ---------------------------------------------------------------- Explorer

/// Start Explorer with no arguments: with no shell window it becomes the shell (taskbar,
/// desktop). Never killed or restarted by Aroot.
pub fn start_explorer() -> bool {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let exe = HSTRING::from(format!("{windir}\\explorer.exe"));
    let r = unsafe { ShellExecuteW(None, w!("open"), &exe, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    let ok = r.0 as isize > 32;
    log(&format!("shell mode: explorer.exe {}", if ok { "started" } else { "could not be started" }));
    ok
}

/// Nothing is the shell right now (no shell window, no other shell's taskbar or desktop).
pub fn no_shell_running() -> bool {
    unsafe { GetShellWindow() }.is_invalid() && !other_shell_windows()
}

/// `aroot --restore-shell` (uninstall runs it): Explorer from the next sign-in, and now if no
/// shell runs. Safe to run any time; changes nothing when Aroot was never the shell.
pub fn restore_shell_cli() {
    disable_shell_setting();
    clear_crash_counter();
    if no_shell_running() {
        start_explorer();
    }
}

/// `aroot --explorer-after <pid>` (started by a crashing shell-mode Aroot): wait until that
/// process is gone, then start Explorer if still nothing is the shell. The wait is on our own
/// (crashed) process, never on another program: a pid that is not an aroot.exe (by its name in
/// a Toolhelp snapshot, no handle) is not opened.
pub fn explorer_after(pid: u32) {
    use windows::Win32::System::Threading::*;
    if !crate::system::sysinfo::is_aroot_pid(pid) {
        log(&format!("--explorer-after: {pid} is not an Aroot process; not waited on"));
    } else if let Ok(h) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        unsafe {
            WaitForSingleObject(h, 15_000);
            let _ = CloseHandle(h);
        }
    }
    // Winlogon may restart the shell itself: give it a moment before taking over.
    std::thread::sleep(std::time::Duration::from_secs(3));
    if no_shell_running() {
        start_explorer();
    } else {
        log("shell mode: a shell is running again; Explorer not started");
    }
}

static EXPLORER_ON_EXIT: AtomicBool = AtomicBool::new(false);

/// Quit Aroot / Restart with Explorer: start Explorer once Aroot's windows are gone.
pub fn explorer_on_exit() {
    EXPLORER_ON_EXIT.store(true, Ordering::Relaxed);
}

/// End of `app::run` (all windows destroyed): Explorer takes over if asked for.
pub fn on_exit() {
    if !is_shell() || !EXPLORER_ON_EXIT.load(Ordering::Relaxed) {
        return;
    }
    if no_shell_running() {
        start_explorer();
    } else if services::shell_window_is_ours() {
        // A window of ours still holds the shell slot until the process ends: the helper waits.
        emergency();
    }
}

/// Panic hook / crash filter, after the usual restore: a session must never be left without a
/// shell. A helper process (our own exe) starts Explorer once this one is gone (the shell
/// window dies with the process; Explorer started before would only open a folder window).
/// The third failed start in a row also takes the Winlogon value away.
pub fn emergency() {
    if !is_shell() {
        return;
    }
    if read_crash_counter() >= CRASH_LIMIT {
        disable_shell_setting();
    }
    let me = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let spawned = std::env::current_exe().ok().and_then(|exe| std::process::Command::new(exe).arg("--explorer-after").arg(me.to_string()).spawn().ok());
    if spawned.is_none() {
        // No helper: start it now (Explorer may then open as a folder window only).
        start_explorer();
    }
}

// ---------------------------------------------------------------- crash counter

/// Starts in shell mode that never reached "ready + 60 s"; the third one goes back to Explorer.
pub const CRASH_LIMIT: u32 = 3;

fn crash_file() -> std::path::PathBuf {
    crate::config::dir().join("shell_starts.txt")
}

pub fn read_crash_counter() -> u32 {
    std::fs::read_to_string(crash_file()).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

pub fn clear_crash_counter() {
    let _ = std::fs::remove_file(crash_file());
}

/// What a start does with the previous count (pure: unit tested): `true` = recover (give the
/// session back to Explorer) instead of starting as the shell.
pub fn crash_recover(previous: u32) -> bool {
    previous >= CRASH_LIMIT
}

/// Count this start. true = recovered (shell value removed, Explorer started, companion mode).
/// A start after a clean quit (Aroot restarting itself) is not counted.
fn crash_counter_start() -> bool {
    let prev = read_crash_counter();
    if std::env::args().any(|a| a == "--restarted") && !crash_recover(prev) {
        return false;
    }
    if crash_recover(prev) {
        disable_shell_setting();
        clear_crash_counter();
        start_explorer();
        return true;
    }
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(crash_file(), (prev + 1).to_string());
    false
}

/// 60 s after "ready": this start counts as good.
pub fn mark_healthy() {
    if is_shell() && read_crash_counter() != 0 {
        clear_crash_counter();
        log("shell mode: running fine, crash counter cleared");
    }
}

// ---------------------------------------------------------------- opening things without Explorer

/// `shell::shell_open` in shell mode: `ms-settings:` links open Aroot's Settings (the Settings
/// app needs Explorer), Store links are refused with a note, and `explorer.exe` always gets a
/// folder (with none, it would try to become the shell). None = open as usual.
pub fn intercept_open(file: &str, params: Option<&str>) -> Option<bool> {
    let lower = file.trim().to_lowercase();
    // Aroot's System Settings replaces the Settings app where it has a pane (ADR-023).
    if let Some(p) = crate::ui::settings::catalog::pane_for_uri(&lower) {
        if post_ctrl_with(OP_SETTINGS, 1 + p.index() as isize) {
            return Some(true);
        }
    }
    if !is_shell() {
        return None;
    }
    if lower.starts_with("ms-settings:") {
        log(&format!("shell mode: {file} needs Companion mode; Aroot Settings instead"));
        post_ctrl(OP_SETTINGS);
        return Some(true);
    }
    if lower.starts_with("ms-windows-store:") {
        log("shell mode: the Microsoft Store needs Companion mode");
        return Some(false);
    }
    if base_name(&lower) == "explorer.exe" && params.is_none_or(|p| p.trim().is_empty()) {
        return Some(crate::system::shell::shell_open(file, Some(&format!("\"{}\"", user_folder()))));
    }
    None
}

/// The user's own folder (File Explorer opens here: Win+E, Finder's New Window).
pub fn user_folder() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
}

fn post_ctrl(op: usize) {
    post_ctrl_with(op, 0);
}

/// false = no Aroot window here to tell (a command-line run).
fn post_ctrl_with(op: usize, data: isize) -> bool {
    let h = crate::app::ctrl_hwnd();
    !h.is_invalid() && unsafe { PostMessageW(Some(h), WM_APP_SHELL, WPARAM(op), LPARAM(data)) }.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_picks_companion_whenever_something_is_the_shell() {
        assert_eq!(decide(true, false, false, None).0, ShellMode::Companion);
        assert_eq!(decide(false, true, false, None).0, ShellMode::Companion);
        // Explorer configured but not up yet (crash, restart): never take over.
        assert_eq!(decide(false, false, true, None).0, ShellMode::Companion);
        assert_eq!(decide(false, false, false, None).0, ShellMode::Shell);
    }

    #[test]
    fn decide_honours_the_flags() {
        assert_eq!(decide(true, true, true, Some(ShellMode::Shell)).0, ShellMode::Shell);
        assert_eq!(decide(false, false, false, Some(ShellMode::Companion)).0, ShellMode::Companion);
    }

    #[test]
    fn shell_commands_are_recognised() {
        assert!(is_explorer_command("explorer.exe"));
        assert!(is_explorer_command("C:\\Windows\\explorer.exe"));
        assert!(is_explorer_command(""));
        assert!(!is_explorer_command("\"C:\\Users\\a\\AppData\\Local\\Programs\\aroot\\aroot.exe\""));
        assert!(is_aroot_command("\"C:\\Users\\a b\\AppData\\Local\\Programs\\aroot\\aroot.exe\""));
        assert!(is_aroot_command("C:\\x\\AROOT.EXE --shell"));
        assert!(!is_aroot_command("C:\\Cairo\\CairoDesktop.exe"));
    }

    #[test]
    fn shell_value_is_quoted() {
        let p = std::path::Path::new("C:\\Users\\a b\\AppData\\Local\\Programs\\aroot\\aroot.exe");
        assert_eq!(shell_value_for(p), "\"C:\\Users\\a b\\AppData\\Local\\Programs\\aroot\\aroot.exe\"");
        assert!(is_aroot_command(&shell_value_for(p)));
    }

    #[test]
    fn crash_counter_recovers_on_the_third_failed_start() {
        assert!(!crash_recover(0));
        assert!(!crash_recover(2));
        assert!(crash_recover(3));
        assert!(crash_recover(9));
    }
}
