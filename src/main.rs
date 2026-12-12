//! Aroot: a macOS-style dock + menu bar for Windows.
//! Lightweight, event-driven, no DLL injection or global hooks, and it "disappears"
//! automatically while a fullscreen game is running.

#![windows_subsystem = "windows"]

mod app; // message loop, state, and wiring of all components
mod config; // %APPDATA%\aroot\config.ini
mod features; // daily workflow: projects, calendar dates, Quick Capture, status items
mod system; // Windows integration
mod ui; // everything visible
mod util; // logging & string helpers

use system::shell;

use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::w;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The running instance's control window (other aroot windows ignore WM_APP commands).
fn running_instance() -> Option<HWND> {
    unsafe { FindWindowW(app::MAIN_CLASS, app::CTRL_TITLE).ok().filter(|h| !h.is_invalid()) }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // Workflow flags (--event, --status, --focus, --ui-hide, --capture, --which-terminal) talk to the running instance.
    if features::ipc::run_cli(&args) {
        return;
    }
    // Developer tooling: off-screen renders, benches, menu and tray checks.
    if dev_command(&args) {
        return;
    }
    if args.iter().any(|a| a == "--restore-taskbar") {
        shell::restore_taskbar();
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--panel") {
        // Open a status panel in the running instance: battery | wifi | control | close
        let w = match args.get(i + 1).map(|s| s.as_str()) {
            Some("battery") => 0,
            Some("wifi") => 1,
            Some("control") => 2,
            Some("calendar") => 3,
            _ => 9,
        };
        if let Some(h) = running_instance() {
            unsafe {
                // Let the instance take the foreground for the panel it opens.
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), app::WM_APP_PANEL, WPARAM(w), LPARAM(0));
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--screenshot") {
        // The running instance saves the screen with its glass to shots\screen.png.
        if let Some(h) = running_instance() {
            unsafe {
                let _ = PostMessageW(Some(h), app::WM_APP_SHOT, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--record") {
        // Demo videos: the running instance shows its windows to screen recorders (on|off).
        let on = args.get(i + 1).is_none_or(|a| a != "off");
        if let Some(h) = running_instance() {
            unsafe {
                let _ = PostMessageW(Some(h), app::WM_APP_SHOT, WPARAM(if on { 1 } else { 2 }), LPARAM(0));
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--quit") {
        // Close the running instance cleanly (no instance: nothing to do).
        if let Some(h) = running_instance() {
            unsafe {
                let _ = PostMessageW(Some(h), app::WM_APP_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        return;
    }
    unsafe {
        let mutex = CreateMutexW(None, true, w!("Local\\aroot.SingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // `--restarted`: the previous instance is shutting down to apply a setting that
            // needs a fresh start; take over once it has released the mutex (or died).
            let restarted = std::env::args().any(|a| a == "--restarted");
            let took_over = restarted
                && match &mutex {
                    Ok(m) => {
                        // A slow shutdown (taskbar restore, a hung window in a shell call) can
                        // take a while: wait up to 30 s, saying so after the first 10.
                        let mut r = WaitForSingleObject(*m, 10_000);
                        if r == WAIT_TIMEOUT {
                            util::log("restart: previous instance still running after 10 s, waiting up to 20 s more");
                            r = WaitForSingleObject(*m, 20_000);
                        }
                        r == WAIT_OBJECT_0 || r == WAIT_ABANDONED
                    }
                    Err(e) => {
                        util::log(&format!("restart: cannot open the instance mutex: {e}"));
                        false
                    }
                };
            if !took_over {
                if restarted {
                    util::log("restart: FAILED, the previous instance did not exit within 30 s; start Aroot again");
                }
                // Already running: leave quietly (a message box would itself show up in the dock).
                return;
            }
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    // Even on a crash, the Windows taskbar is restored.
    std::panic::set_hook(Box::new(|info| {
        util::log(&format!("PANIC: {info}"));
        shell::emergency_restore();
    }));
    install_crash_handler();
    features::ext::startup();
    app::run();
}

/// Hard crashes (access violation, stack overflow, ...) never reach the panic hook: restore the
/// taskbar from an unhandled-exception filter too, then let Windows end the process as usual.
fn install_crash_handler() {
    type Filter = unsafe extern "system" fn(*const core::ffi::c_void) -> i32;
    // kernel32 export; declared here because the crate's Diagnostics_Debug feature isn't enabled.
    windows_core::link!("kernel32.dll" "system" fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>);
    unsafe {
        SetUnhandledExceptionFilter(Some(on_crash));
    }
}

unsafe extern "system" fn on_crash(info: *const core::ffi::c_void) -> i32 {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::SeqCst) {
        // The crashing thread may be out of stack or hold a lock (heap, log file): clean up on
        // a fresh thread and never wait more than a moment for it.
        if let Ok(t) = CreateThread(None, 0, Some(crash_cleanup), Some(info), THREAD_CREATION_FLAGS(0), None) {
            WaitForSingleObject(t, 3000);
            let _ = CloseHandle(t);
        }
    }
    0 // EXCEPTION_CONTINUE_SEARCH: Windows Error Reporting ends the process
}

unsafe extern "system" fn crash_cleanup(info: *mut core::ffi::c_void) -> u32 {
    // EXCEPTION_POINTERS -> EXCEPTION_RECORD { ExceptionCode: u32, flags: u32, record: ptr, address: ptr }
    let rec = if info.is_null() { std::ptr::null() } else { *(info as *const *const u32) };
    if !rec.is_null() {
        let code = *rec;
        let addr = *(rec.add(2) as *const *const u32).add(1);
        util::log(&format!("CRASH: exception {code:#010x} at {addr:?}"));
    }
    shell::emergency_restore();
    0
}

// ---------------------------------------------------------------- developer tooling

/// The published build has no developer flags.
#[cfg(not(aroot_dev))]
fn dev_command(_args: &[String]) -> bool {
    false
}

#[cfg(aroot_dev)]
/// Developer and test flags (renders, benches, `--menu`, `--menu-test`, `--tray-*`). true = handled
/// (the process ends).
fn dev_command(args: &[String]) -> bool {
    if let Some(i) = args.iter().position(|a| a == "--menus-render") {
        // Off-screen check of an app's menus: PNGs only, no window, no running instance touched.
        // --menus-render <dir> <exe|desktop|mirror-sample> [dark]
        let out = args.get(i + 1).cloned().unwrap_or_else(|| "menus".into());
        let exe = args.get(i + 2).cloned().unwrap_or_else(|| "chrome.exe".into());
        app::render_menus(&out, &exe, args.iter().any(|a| a == "dark"));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--cc-render") {
        // Check the Control Center by eye without touching the screen: every view is rendered
        // to PNGs (no window, no taskbar change, no instance mutex, no setting changed) plus
        // cc-report.txt with a read-only probe of this PC's devices. Default: %APPDATA%\aroot\shots.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::panel::render_cc_shots(&dir);
        let _ = std::fs::write(dir.join("cc-report.txt"), report);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--wifi-render") {
        // The Wi‑Fi sheets (password, enterprise, Join Other Network), menus and states as PNGs,
        // plus sample profile XML: no window, no network joined, no profile saved.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::panel::render_wifi_shots(&dir);
        let _ = std::fs::write(dir.join("wifi-report.txt"), report);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--menu") {
        // Open a menu in the running instance (for checking menus by eye):
        // --menu logo|app|file|edit|view|window|help|menu<N>|dock|item<N> [row whose submenu to open]
        // (file/edit/view = the front app's first three menus, window/help its last two,
        // menu<N> = its Nth menu title)
        let w = menu_code(args.get(i + 1).map(|s| s.as_str()));
        let sub = args.get(i + 2).and_then(|s| s.parse::<isize>().ok()).map(|r| r + 1).unwrap_or(0);
        let sub = sub | if args.iter().any(|a| a == "--peek") { 1 << 16 } else { 0 };
        let sub = sub | if args.iter().any(|a| a == "--shot") { 1 << 17 } else { 0 };
        let sub = sub | if args.iter().any(|a| a == "--alt") { 1 << 18 } else { 0 };
        if let Some(h) = running_instance() {
            unsafe {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), app::WM_APP_MENU, WPARAM(w), LPARAM(sub));
            }
        }
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--tray-list" || a == "--tray-click" || a == "--menu-test") {
        // Checks without touching the screen: list the hosted tray icons (to the log), send a
        // click to one, or click a menu row in a menu shown off-screen (dry run, logged).
        let arg = |k: usize| args.get(i + k).and_then(|s| s.parse::<isize>().ok()).unwrap_or(0);
        let (op, lp) = match args[i].as_str() {
            "--tray-list" => (1usize, 0isize),
            "--tray-click" => {
                let kind = match args.get(i + 2).map(|s| s.as_str()) {
                    Some("right") => 3,
                    Some("double") => 4,
                    _ => 2,
                };
                (kind, arg(1))
            }
            _ => {
                let menu = menu_code(args.get(i + 1).map(|s| s.as_str())) as isize;
                let row = arg(2);
                let sub = args.get(i + 3).and_then(|s| s.parse::<isize>().ok()).map(|r| r + 1).unwrap_or(0);
                (5, (menu << 16) | (row << 8) | sub)
            }
        };
        if let Some(h) = running_instance() {
            unsafe {
                let _ = PostMessageW(Some(h), app::WM_APP_TEST, WPARAM(op), LPARAM(lp));
            }
        }
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--spotlight-render") {
        // Check Spotlight by eye without showing anything: `--spotlight-render <dir> [query...]`
        // writes PNGs (empty, each query, calculator; light + dark) and spotlight-render.txt.
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| config::dir().join("shots").to_string_lossy().into_owned());
        let queries: Vec<String> = args.iter().skip(i + 2).cloned().collect();
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::spotlight::render_png(std::path::Path::new(&dir), &queries);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--dialog-render") {
        // Check the Apple-menu dialogs by eye without showing anything: `--dialog-render <dir>`
        // writes PNGs (alerts, About This PC, Force Quit; light + dark, scale 1.5) and
        // dialog-render.txt. No window, no instance touched, nothing shut down or ended.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::dialog::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--desk-render") {
        // Check the desktop widgets by eye without showing anything: `--desk-render <dir>` writes
        // PNGs (every widget in full colour, dimmed and halfway; other states; light + dark)
        // and desk-render.txt. No window, no instance touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::desk::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--glass-peek" || a == "--liquid-peek") {
        // Hidden test flag: `--glass-peek <dir> [scale]` shows sample glass for ~0.4 s near the
        // bottom-left corner (only after 5 s without input; no focus, no input) and saves a
        // screen grab of it plus glass-peek.txt. The running instance is not touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let scale = args.get(i + 2).and_then(|a| a.parse::<f32>().ok());
        let report = ui::glasslab::peek(&dir, scale, args[i] == "--liquid-peek");
        let _ = std::fs::write(dir.join("glass-peek.txt"), report);
        // Capture / composition threads must not keep the process alive.
        std::process::exit(0);
    }
    if let Some(i) = args.iter().position(|a| a == "--liquid-bench") {
        // Test only: the liquid glass's cost while something animates under it / away from it.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::glasslab::bench(&dir);
        let _ = std::fs::write(dir.join("liquid-bench.txt"), report);
        std::process::exit(0);
    }
    if args.iter().any(|a| a == "--dock-bench") {
        // Off-screen: the cost of one dock magnification frame (no window shown).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::dock::bench();
        let _ = std::fs::create_dir_all(config::dir().join("shots"));
        let _ = std::fs::write(config::dir().join("shots").join("dock-bench.txt"), report);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--lens-render") {
        // Check the dock's liquid edge by eye: `--lens-render <dir>` bakes it from this PC's
        // wallpaper at scale 1.0/1.25/1.5 and writes PNGs + lens-report.txt. No window.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::lens::render_png(&dir);
        return true;
    }
    false
}

#[cfg(aroot_dev)]
/// A menu's code for `--menu` / `--menu-test` (see `App::cli_menu`):
/// logo|app|file|edit|view|window|help|dock|extra0|extra1|tray|strip|settings<N>|menu<N>|item<N>
/// (file/edit/view = the front app's first three menus, window/help its last two, menu<N> = its
/// Nth menu title, item<N> = the Nth dock icon). Unknown: 99 (no menu).
fn menu_code(name: Option<&str>) -> usize {
    let num = |x: &str| x.parse::<usize>().unwrap_or(0);
    match name {
        Some("logo") => 0,
        Some("app") => 1,
        Some("file") => 2,
        Some("edit") => 3,
        Some("view") => 4,
        Some("window") => 5,
        Some("help") => 6,
        Some("dock") => 7,
        Some("extra0") => 8,
        Some("extra1") => 9,
        Some("tray") => 10,
        Some("strip") => 11,
        Some(x) if x.starts_with("settings") => 20 + num(&x[8..]).min(4),
        Some(x) if x.starts_with("menu") => 40 + num(&x[4..]).min(19),
        Some(x) if x.starts_with("item") => 100 + num(&x[4..]),
        _ => 99,
    }
}
