//! Aroot: a macOS-style dock + menu bar for Windows.
//! Lightweight, event-driven, no DLL injection or global hooks, and it "disappears"
//! automatically while a fullscreen game is running.

#![windows_subsystem = "windows"]

mod app; // message loop, state, and wiring of all components
mod config; // %APPDATA%\aroot\config.ini
mod features; // daily workflow: projects, calendar dates, Quick Capture, status items
mod shell; // shell mode (ADR-022): Aroot as the Windows shell, behind one mode flag
mod system; // Windows integration
mod ui; // everything visible
mod util; // logging & string helpers

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, Ordering};

use windows::core::{w, PCWSTR};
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
    if args.get(1).is_some_and(|a| a == "--guard") {
        // The taskbar's guard (ADR-030): waits for that Aroot to end. First here: it needs
        // nothing that follows.
        system::guard::cli(&args[2..]);
        return;
    }
    if args.get(1).is_some_and(|a| a == "--properties") {
        // Get Info: Windows' Properties sheet, in a process of its own (ADR-030).
        system::properties::cli(&args[2..]);
        return;
    }
    if args.get(1).is_some_and(|a| a == "--version") {
        util::console();
        println!("Aroot {}", system::update::VERSION);
        return;
    }
    if args.get(1).is_some_and(|a| a == "--pick-note") {
        // Windows' Open dialog for a Reminders widget's note, in a process of its own.
        system::pick::cli(&args[2..]);
        return;
    }
    // Workflow flags (--event, --status, --focus, --ui-hide, --capture, --which-terminal) talk to the running instance.
    if features::ipc::run_cli(&args) {
        return;
    }
    // Developer tooling: off-screen renders, benches, menu and tray checks.
    if dev_command(&args) {
        ui::release();
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--admin") {
        // The padlock (System Settings): one fixed, validated operation as administrator.
        std::process::exit(system::admin::cli(&args[i + 1..]));
    }
    if let Some(i) = args.iter().position(|a| a == "--identity") {
        // Aroot's package identity (sparse package, ADR-023): install | remove | status.
        util::console();
        std::process::exit(system::identity::cli(&args[i + 1..]));
    }
    if let Some(i) = args.iter().position(|a| a == "--notify-takeover") {
        // Every app's notifications as Aroot banners (ADR-023): on | off | status.
        util::console();
        std::process::exit(notify_takeover_cli(args.get(i + 1).map(|s| s.as_str())));
    }
    if args.iter().any(|a| a == "--restore-taskbar") {
        system::shell::restore_taskbar();
        if system::solo::left_dark() && running_instance().is_none() {
            system::solo::light_up();
        }
        return;
    }
    if args.iter().any(|a| a == "--restore-shell") {
        // Explorer as the shell again (ADR-022; uninstall runs this): the Winlogon value goes,
        // and Explorer starts now if nothing is the shell.
        shell::restore_shell_cli();
        // Traffic light plates (ADR-024): caption colours a crashed session left on windows.
        let n = ui::traffic_plate::restore_marked();
        if n > 0 {
            util::log(&format!("--restore-shell: caption colours of {n} window(s) put back"));
        }
        // Windows' own notification banners back, if the notification takeover turned them off.
        if !system::toasts::restore_banners() {
            util::log("--restore-shell: Windows' notification banners could not all be restored; the backup is kept");
        }
        // "Take over Windows" (ADR-023) off: Explorer's DisabledHotkeys as it was.
        shell::takeover::restore_cli(running_instance());
        // "Optimize Windows" (ADR-023): every saved tweak back (machine ones only when elevated).
        if let Err(e) = system::tune::restore_all() {
            util::log(&format!("--restore-shell: tune restore: {e}"));
        }
        // Native title bars: other apps' settings as they were (running apps stay saved).
        match system::apptitle::restore_all() {
            Ok(r) if !r.busy.is_empty() || !r.failed.is_empty() => util::log(&format!("--restore-shell: app title bars kept for {:?} {:?}", r.busy, r.failed)),
            Ok(_) => {}
            Err(e) => util::log(&format!("--restore-shell: app title bars: {e}")),
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--app-titlebars") {
        // Native title bars in other apps' own settings: list | apply <id> | restore [ids].
        util::console();
        std::process::exit(system::apptitle::cli(&args[i + 1..]));
    }
    if let Some(i) = args.iter().position(|a| a == "--tune") {
        // "Optimize Windows" (ADR-023): list | status | apply <ids> | restore [ids].
        util::console();
        std::process::exit(system::tune::cli(&args[i + 1..]));
    }
    if let Some(i) = args.iter().position(|a| a == "--takeover") {
        // "Take over Windows" (ADR-023): on | off | status. Through the running instance when
        // there is one (it asks about signing out), here otherwise.
        util::console();
        let code = shell::takeover::cli(args.get(i + 1).map(|s| s.as_str()), running_instance());
        std::process::exit(code);
    }
    if let Some(i) = args.iter().position(|a| a == "--takeover-probe") {
        // Which chords Windows lets Aroot register right now, and the switch's state: each chord
        // is registered and released at once (nothing pressed, no hook). Writes
        // takeover-probe.txt (`<dir>`, default the shots folder), prints and logs it.
        util::console();
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        shell::takeover::probe(&dir);
        return;
    }
    if let Some(pid) = args.iter().position(|a| a == "--explorer-after").and_then(|i| args.get(i + 1)).and_then(|p| p.parse::<u32>().ok()) {
        // Started by a crashing shell-mode Aroot: Explorer once that process is gone.
        shell::explorer_after(pid);
        return;
    }
    if args.iter().any(|a| a == "--restore-look") {
        // Put Windows' own look back as it was before "macOS look" (ADR-020; uninstall runs this).
        if !system::look::restore_now() {
            util::log("--restore-look: some values could not be written; the backup is kept");
        }
        return;
    }
    if args.iter().any(|a| a == "--restore-window-style") {
        // Put back what Window style set on other apps' windows if a session ended without
        // doing it (ADR-021; uninstall runs this). Listed games are never touched.
        let cfg = config::Config::load();
        system::winstyle::recover(&|n| cfg.protect(n));
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--panel") {
        // Open a status panel in the running instance: battery | wifi | control | calendar | notifications | close
        let w = match args.get(i + 1).map(|s| s.as_str()) {
            Some("battery") => 0,
            Some("wifi") => 1,
            Some("control") => 2,
            Some("calendar") => 3,
            Some("notifications") => 4,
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
    if args.iter().any(|a| a == "--mission") {
        // Open or close Mission Control in the running instance (it takes the foreground).
        if let Some(h) = running_instance() {
            unsafe {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                let _ = AllowSetForegroundWindow(pid);
                let _ = PostMessageW(Some(h), ui::mission::WM_APP_MISSION, WPARAM(1), LPARAM(0));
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
    util::log(&format!("Aroot {} starts", system::update::VERSION));
    // Companion or shell mode, once (after the single-instance check: an instance handing over
    // is gone by now).
    shell::init(&args);
    ui::notify::set_shell_mode(shell::is_shell());
    // Even on a crash, the Windows taskbar is restored (shell mode: Explorer takes over).
    std::panic::set_hook(Box::new(|info| {
        // The taskbars before anything that takes memory (the log line).
        let done = system::shell::emergency_restore();
        system::solo::emergency();
        system::perf::etw::stop_stale();
        util::log(&format!("PANIC: {info}"));
        crash_restore(done);
    }));
    install_crash_handler();
    features::ext::startup();
    app::run();
    // Shell mode, Quit / Restart with Explorer: Explorer once our windows are gone.
    shell::on_exit();
}

/// `aroot --notify-takeover on|off|status`. A running Aroot does the switching itself (it runs
/// the helper); without one this process does it and saves `notify_takeover`.
fn notify_takeover_cli(verb: Option<&str>) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let on = match verb {
        Some("on") => true,
        Some("off") => false,
        Some("status") | None => {
            println!("{}", system::toasts::status_text(config::Config::load().notify_takeover).trim_end());
            return 0;
        }
        Some(v) => {
            println!("error: unknown verb {v:?} (on | off | status)");
            return 1;
        }
    };
    if let Some(h) = running_instance() {
        unsafe {
            let _ = PostMessageW(Some(h), ui::notify::WM_APP_NOTIFY, WPARAM(app::NOTIFY_TAKEOVER), LPARAM(on as isize));
        }
        println!("asked the running Aroot to turn the notification takeover {}", if on { "on (it may ask for permission)" } else { "off" });
        return 0;
    }
    match system::toasts::set_takeover(on) {
        Ok(m) => {
            let mut cfg = config::Config::load();
            if !cfg.is_unreadable() && cfg.notify_takeover != on {
                cfg.notify_takeover = on;
                cfg.save();
            }
            // "Take over Windows" on: its Notification Center part follows (never with this on).
            if cfg.takeover && shell::takeover::written() && !cfg.is_unreadable() {
                let parts = shell::takeover::parts_from(&cfg);
                if shell::takeover::parts_written() != parts {
                    if let Err(e) = shell::takeover::set(true, parts) {
                        println!("take over: {e}");
                    }
                }
            }
            println!("{m}");
            0
        }
        Err(e) => {
            println!("error: {e}");
            1
        }
    }
}

/// The crash cleanup thread, started with the process and blocked on `CRASH_GO` until a hard
/// crash sets it (no work, no wake-ups before that). A crash then needs no new thread, and the
/// taskbars come back before anything takes memory from the heap: the crash may have happened
/// while the heap's lock was held.
static CRASH_GO: AtomicIsize = AtomicIsize::new(0);
static CRASH_THREAD: AtomicIsize = AtomicIsize::new(0);
/// The crash's `EXCEPTION_POINTERS`, for the log line after the taskbars.
static CRASH_INFO: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Hard crashes (access violation, stack overflow, ...) never reach the panic hook: restore the
/// taskbar from an unhandled-exception filter too, then let Windows end the process as usual.
fn install_crash_handler() {
    util::prepare_crash_log();
    type Filter = unsafe extern "system" fn(*const core::ffi::c_void) -> i32;
    // kernel32 export; declared here because the crate's Diagnostics_Debug feature isn't enabled.
    windows_core::link!("kernel32.dll" "system" fn SetUnhandledExceptionFilter(filter: Option<Filter>) -> Option<Filter>);
    unsafe {
        if let Ok(go) = CreateEventW(None, true, false, PCWSTR::null()) {
            CRASH_GO.store(go.0 as isize, Ordering::Release);
            match CreateThread(None, 0, Some(crash_waiter), None, THREAD_CREATION_FLAGS(0), None) {
                Ok(t) => CRASH_THREAD.store(t.0 as isize, Ordering::Release),
                Err(_) => {
                    CRASH_GO.store(0, Ordering::Release);
                    let _ = CloseHandle(go);
                }
            }
        }
        SetUnhandledExceptionFilter(Some(on_crash));
    }
}

unsafe extern "system" fn crash_waiter(_: *mut core::ffi::c_void) -> u32 {
    let go = CRASH_GO.load(Ordering::Acquire);
    if go == 0 || WaitForSingleObject(HANDLE(go as *mut _), INFINITE) != WAIT_OBJECT_0 {
        return 0;
    }
    crash_cleanup(CRASH_INFO.load(Ordering::Acquire))
}

unsafe extern "system" fn on_crash(info: *const core::ffi::c_void) -> i32 {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::SeqCst) {
        // The crashing thread may be out of stack or hold a lock (heap, log file): clean up on
        // the waiting thread (a fresh one if it never started) and never wait more than a
        // moment for it.
        CRASH_INFO.store(info as *mut _, Ordering::Release);
        let (go, t) = (CRASH_GO.load(Ordering::Acquire), CRASH_THREAD.load(Ordering::Acquire));
        if go != 0 && t != 0 && SetEvent(HANDLE(go as *mut _)).is_ok() {
            WaitForSingleObject(HANDLE(t as *mut _), 3000);
        } else if let Ok(t) = CreateThread(None, 0, Some(crash_cleanup), Some(info), THREAD_CREATION_FLAGS(0), None) {
            WaitForSingleObject(t, 3000);
            let _ = CloseHandle(t);
        }
    }
    0 // EXCEPTION_CONTINUE_SEARCH: Windows Error Reporting ends the process
}

unsafe extern "system" fn crash_cleanup(info: *mut core::ffi::c_void) -> u32 {
    // First, with nothing from the heap: the taskbar and what else Windows needs back.
    let done = system::shell::emergency_restore();
    system::solo::emergency();
    system::perf::etw::stop_stale();
    // EXCEPTION_POINTERS -> EXCEPTION_RECORD { ExceptionCode: u32, flags: u32, record: ptr, address: ptr }
    let rec = if info.is_null() { std::ptr::null() } else { *(info as *const *const u32) };
    if !rec.is_null() {
        let code = *rec;
        let addr = *(rec.add(2) as *const *const u32).add(1);
        util::log_crash(format_args!("CRASH: exception {code:#010x} at {addr:?}{}", if done { "" } else { " (taskbar auto-hide still to restore)" }));
    }
    // What takes memory, last: should the heap be locked, the crashing thread stops waiting and
    // the process ends all the same.
    crash_restore(done);
    0
}

/// Panic hook and crash filter, after the steps that need no memory (the taskbar, then the
/// frame-rate trace session, ADR-026): a shell for the session (shell mode), the taskbar's
/// auto-hide if it is not back yet (`taskbar_done`), other apps' windows as they were (ADR-021;
/// if the record is busy, the next start does it), last the traffic light plates' marks on them
/// (ADR-024).
fn crash_restore(taskbar_done: bool) {
    shell::emergency();
    if !taskbar_done && system::tray::appbar_reachable() {
        system::shell::restore_taskbar();
    }
    system::winstyle::emergency_revert();
    // A hung app must not keep a dying Aroot alive: a second at most.
    let (tx, rx) = std::sync::mpsc::channel();
    if std::thread::Builder::new().spawn(move || tx.send(ui::traffic_plate::restore_marked())).is_ok() {
        let _ = rx.recv_timeout(std::time::Duration::from_secs(1));
    }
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
    // Renders only: `--tint <0..1>` draws the glass at that Liquid Glass tint (Clear 0, Tinted 1).
    if let Some(t) = args.iter().position(|a| a == "--tint").and_then(|i| args.get(i + 1)).and_then(|v| v.parse::<f32>().ok()) {
        ui::backdrop::set_tint(t);
    }
    if let Some(i) = args.iter().position(|a| a == "--look-render") {
        // Check Aroot's pointers and wallpapers by eye: `--look-render <dir>` writes the pointer
        // sheets, the pointer files and both wallpapers. Nothing is applied to Windows.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = system::look::render(&dir);
        let _ = std::fs::write(dir.join("look-render.txt"), report.join("\n"));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--perf-probe") {
        // The game stats panel's numbers on this PC (ADR-026): CPU/GPU load and temperature
        // sources, trace permission, FPS of the window in front. Writes perf-probe.txt.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let text = system::perf::probe(&dir);
        util::log(&format!("perf probe:\n{text}"));
        return true;
    }
    if args.iter().any(|a| a == "--shell-dry") {
        // What shell mode would decide on this PC (mode, work areas, startup items, Win+ keys):
        // `--shell-dry [dir]` writes shell-dry.txt. Nothing is changed, started or shown.
        shell::dry::run(args);
        return true;
    }
    if args.iter().any(|a| a == "--winstyle-helper") {
        // Only started by --winstyle-test: a hidden window of this helper process to style.
        system::winstyle::helper();
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--winstyle-test") {
        // Window style (ADR-021) on our own hidden test window in a helper process: applies,
        // reads back, recovers; writes winstyle-test.txt. No other window is touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let _ = system::winstyle::self_test(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--traffic-test") {
        // Traffic light plates (ADR-024) on off-screen test windows of our own (a native caption:
        // owned plate; a self-drawn one: child plate), probes, PNGs (traffic-*.png), then a fast
        // move across two monitors on the real screen with our own window (skip: --no-screen),
        // traffic-motion.csv + traffic-test.txt. No other window is touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let report = ui::traffic_plate::self_test(&dir);
        let _ = std::fs::write(dir.join("traffic-test.txt"), report);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--settings-render") {
        // System Settings panes as PNGs with sample Windows values, never shown:
        // `--settings-render <pane-id|all> [--dark] [--search <text>] [--out <dir>]`.
        let which = args.get(i + 1).filter(|a| !a.starts_with("--")).cloned().unwrap_or_else(|| "all".into());
        let dark = args.iter().any(|a| a == "--dark");
        let after = |flag: &str| args.iter().position(|a| a == flag).and_then(|k| args.get(k + 1)).cloned();
        let dir = after("--out").map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        ui::backdrop::pretend_face(true);
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::settings::render_png(&which, dark, &dir, after("--search").as_deref());
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("settings-render.txt"), report.join("\n"));
        return true;
    }
    if args.iter().any(|a| a == "--welcome-render") {
        // The welcome window's steps as PNGs, never shown: `--welcome-render [--dark] [--out <dir>]`.
        let dark = args.iter().any(|a| a == "--dark");
        let dir = args.iter().position(|a| a == "--out").and_then(|k| args.get(k + 1)).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::welcome::render_png(dark, &dir);
        let _ = std::fs::write(dir.join("welcome-render.txt"), report.join("\n"));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--menus-render") {
        // Off-screen check of an app's menus: PNGs only, no window, no running instance touched.
        // --menus-render <dir> <exe|desktop|mirror-sample> [dark]
        let out = args.get(i + 1).cloned().unwrap_or_else(|| "menus".into());
        let exe = args.get(i + 2).cloned().unwrap_or_else(|| "chrome.exe".into());
        app::render_menus(&out, &exe, args.iter().any(|a| a == "dark"));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--bar-render") {
        // Check the menu bar by eye without touching the screen: `--bar-render <dir>` writes PNGs
        // of the bar (light and dark) with sample tray icons, the overflow folded, expanded and
        // in the middle of folding, a crowded bar, the battery states, and Dock name labels.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::bar::render_png(&dir);
        app::render_displays(&dir);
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
    if let Some(i) = args.iter().position(|a| a == "--capture-render") {
        // Check Quick Capture by eye without showing anything: `--capture-render <dir>` writes PNGs
        // of its states (light + dark).
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::capture::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--mission-render") {
        // Check Mission Control's layout by eye without showing anything: `--mission-render <dir>`
        // writes PNGs (sample window sets, the enter animation, Reduce Motion, this PC's windows
        // with stand-ins for the live thumbnails) and mission-render.txt. No instance touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::mission::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--switcher-render") {
        // Check the app switcher by eye without showing anything: `--switcher-render <dir>`
        // writes PNGs (6 and 14 apps, selection first/middle/last; light + dark, scale 1.5)
        // and switcher-render.txt. No window, no hotkey, no instance touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::switcher::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--switcher-probe") {
        // Which switcher chords Windows lets Aroot register now (Alt+Tab, Alt+`, Win+Tab, ...):
        // each is registered and unregistered at once (held for microseconds, nothing pressed,
        // no hook). Writes switcher-probe.txt (`<dir>`, default the shots folder) and logs it.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        ui::switcher::probe(&dir);
        return true;
    }
    if args.iter().any(|a| a == "--update-check") {
        // The update check once, as the button in About Aroot does it (ADR-031): prints the answer.
        println!("{:?}", system::update::ask());
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--dialog-render") {
        // Check the Apple-menu dialogs by eye without showing anything: `--dialog-render <dir>`
        // writes PNGs (alerts, About This PC, About Aroot, Force Quit; light + dark, scale 1.5) and
        // dialog-render.txt. No window, no instance touched, nothing shut down or ended.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::dialog::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--desktop-render") {
        // Check the shell-mode desktop by eye without showing anything: `--desktop-render <dir>`
        // writes PNGs (this PC's Desktop items over its wallpaper at 2560 x 1600 @ 150 % and
        // 1920 x 1080 @ 100 %, light and dark: selection, rubber band, menus, drag) and
        // desktop-render.txt. No window, no instance touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::desktop::render_png(&dir);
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
    if let Some(i) = args.iter().position(|a| a == "--desk-liquid") {
        // The desktop widgets through the real Liquid Glass shader over still wallpapers:
        // `--desk-liquid <dir> [image...]` writes PNGs and desk-liquid.txt. No window, no capture.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let images: Vec<String> = args.iter().skip(i + 2).filter(|a| !a.starts_with("--")).cloned().collect();
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::desk::render_liquid(&dir, &images);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--perf-render") {
        // The game stats panel (ADR-026) in its states, light and dark: PNGs and perf-render.txt.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::perf::render_png(&dir);
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--notify-render") {
        // Check the notification banners and the Notification Center by eye without showing
        // anything: `--notify-render <dir>` writes PNGs and notify-render.txt.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        ui::notify::render_png(&dir);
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
        // Off-screen: the cost of one dock magnification frame, drawn in software and moved by the
        // compositor (`dock_compositor`), at 100 % and 200 %. No window is shown.
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::dock::bench::run();
        let _ = std::fs::create_dir_all(config::dir().join("shots"));
        let _ = std::fs::write(config::dir().join("shots").join("dock-bench.txt"), report);
        // (Composition threads must not keep the process alive.)
        std::process::exit(0);
    }
    if let Some(i) = args.iter().position(|a| a == "--dock-comp-render") {
        // The Dock as our software draws it and as the compositor shows it (ADR-049), side by side:
        // `--dock-comp-render <dir>` writes PNGs, how far apart they are and the costs of both
        // (dock-comp.txt). The visuals belong to no window, nothing is shown.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let _ = std::fs::create_dir_all(&dir);
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let report = ui::dock::comp::render_png(&dir);
        print!("{report}");
        let _ = std::fs::write(dir.join("dock-comp.txt"), report);
        std::process::exit(0);
    }
    if let Some(i) = args.iter().position(|a| a == "--dock-render") {
        // Check the Dock by eye without showing anything: `--dock-render <dir> [--size N]
        // [--tint T] [--scale S]` writes PNGs (light/dark mode over a dark and a light wallpaper sample,
        // magnified, every icon style) and dock-render.txt. No window, no instance touched.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let num = |k: &str| args.iter().position(|a| a == k).and_then(|j| args.get(j + 1)).and_then(|v| v.parse::<f32>().ok());
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let d = config::Config::default();
        let report = ui::dock::render_png(&dir, num("--size").unwrap_or(d.icon_size), num("--tint").unwrap_or(d.glass_tint), num("--scale").unwrap_or(1.5).clamp(1.0, 3.0));
        print!("{report}");
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--liquid-render") {
        // The real Liquid Glass shader off-screen: `--liquid-render <dir> <image…> [--tint T]
        // [--scale S]` writes the Dock, a menu, a panel, Spotlight and a glass bar over each image,
        // light and dark (liquid-<image>-light|dark.png + liquid-render.txt). Nothing shown.
        // `--prism K --sheen K`: with the coloured edge (ADR-050), at these strengths.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let num = |k: &str| args.iter().position(|a| a == k).and_then(|j| args.get(j + 1)).and_then(|v| v.parse::<f32>().ok());
        let mut images = Vec::new();
        let mut j = i + 2;
        while let Some(a) = args.get(j).filter(|a| !a.starts_with("--")) {
            images.push(std::path::PathBuf::from(a));
            j += 1;
        }
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        let tint = num("--tint").unwrap_or(config::Config::default().glass_tint);
        ui::backdrop::set_tint(tint);
        ui::liquid::try_prism(num("--prism").unwrap_or(0.0), num("--sheen").unwrap_or(0.0));
        print!("{}", ui::liquid::render_png(&dir, &images, tint, num("--scale").unwrap_or(1.5).clamp(1.0, 3.0)));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--pour-render") {
        // Glass pouring out of the Dock (ADR-048), moment by moment, off-screen: `--pour-render <dir>`
        // (`--prism`: with the coloured edge) writes sheets of a menu, a preview card and one at the screen's edge, opening and closing,
        // light and dark, over a page of text and a picture, at 1x and 2x. No window, no capture.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        ui::backdrop::set_tint(config::Config::default().glass_tint);
        if args.iter().any(|a| a == "--prism") {
            ui::liquid::set_prism(true);
        }
        unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        }
        print!("{}", ui::liquid::render_pour_png(&dir));
        return true;
    }
    if let Some(i) = args.iter().position(|a| a == "--liquid-cost-render") {
        // What one glass render costs the UI thread, by section: `--liquid-cost-render <dir>`
        // writes liquid-cost.txt and the scene (liquid-cost.png). No window, no capture.
        let dir = args.get(i + 1).filter(|a| !a.starts_with("--")).map(std::path::PathBuf::from).unwrap_or_else(|| config::dir().join("shots"));
        let _ = std::fs::create_dir_all(&dir);
        let report = ui::liquid::cost_report(&dir);
        print!("{report}");
        let _ = std::fs::write(dir.join("liquid-cost.txt"), report);
        // (Composition threads must not keep the process alive.)
        std::process::exit(0);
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
/// logo|app|file|edit|view|window|help|dock|extra0|extra1|tray|settings<N>|menu<N>|item<N>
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
        Some(x) if x.starts_with("settings") => 20 + num(&x[8..]).min(5),
        Some(x) if x.starts_with("menu") => 40 + num(&x[4..]).min(19),
        Some(x) if x.starts_with("item") => 100 + num(&x[4..]),
        _ => 99,
    }
}
