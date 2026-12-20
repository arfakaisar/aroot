//! `aroot --shell-dry [dir]`: what shell mode would decide on this PC, changing nothing. No
//! window is created, no registry value or system setting is written, nothing is started.
//! Writes `shell-dry.txt` (default `%APPDATA%\aroot\shots`) and the same lines to the log.

use std::fmt::Write as _;

use super::*;

pub fn report(args: &[String]) -> String {
    let mut o = String::new();
    let d = detect(args);
    let _ = writeln!(o, "Aroot shell mode, dry run (nothing changed)");
    let _ = writeln!(o, "\n[mode]");
    let _ = writeln!(o, "result: {:?} ({})", d.result, d.reason);
    let _ = writeln!(o, "flag: {}", match d.forced { Some(ShellMode::Shell) => "--shell", Some(ShellMode::Companion) => "--noshell", None => "none" });
    let _ = writeln!(o, "GetShellWindow: {}{}", if d.shell_window { "a window" } else { "none" }, if services::shell_window_is_ours() { " (ours)" } else { "" });
    let _ = writeln!(o, "another shell's Shell_TrayWnd/Progman: {}", d.other_shell);
    let _ = writeln!(o, "Winlogon shell for this user: \"{}\" (HKCU value: {})", d.configured, user_shell_value().unwrap_or_else(|| "none".into()));
    let _ = writeln!(o, "Settings switch \"Use Aroot as the Windows shell\": {}", if shell_setting_on() { "on" } else { "off" });
    let inst = installed_exe();
    let _ = writeln!(
        o,
        "installed exe: {} ({}); the switch would write Shell = {}",
        inst.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        if inst.as_ref().is_some_and(|p| p.exists()) { "present" } else { "missing" },
        inst.as_ref().map(|p| shell_value_for(p)).unwrap_or_default()
    );
    let n = read_crash_counter();
    let _ = writeln!(o, "crash counter: {n} unfinished start(s); next shell start would {}", if crash_recover(n) { "go back to Explorer" } else { "run as the shell" });

    let cfg = crate::config::Config::load();
    let _ = writeln!(o, "\n[work area] (menu bar {} px at this scale; Dock reserve only in \"always\" mode)", bar_px(&cfg));
    let top = if cfg.menubar { bar_px(&cfg) } else { 0 };
    for m in services::monitors() {
        let w = services::wanted_work_area(&m, top, 0);
        let _ = writeln!(
            o,
            "{} monitor {:?}: now {:?} -> would be {:?}{}",
            if m.primary { "primary" } else { "other" },
            (m.rect.left, m.rect.top, m.rect.right, m.rect.bottom),
            (m.work.left, m.work.top, m.work.right, m.work.bottom),
            (w.left, w.top, w.right, w.bottom),
            match (m.primary, cfg.dock_mode, cfg.menubar_displays) {
                (true, crate::config::DockMode::Always, _) => " (minus the Dock's height)",
                (false, _, crate::config::BarDisplays::All) if cfg.menubar => " (minus its own menu bar)",
                _ => "",
            }
        );
    }

    let _ = writeln!(o, "\n[startup items] (already run in this logon: {})", startup::ran_this_logon());
    let protect = |n: &str| cfg.protect(n);
    let items = startup::collect(&protect);
    for it in &items {
        let state = if it.disabled {
            "SKIP (off in Task Manager)".to_string()
        } else if let Some(s) = it.skip {
            format!("SKIP ({s})")
        } else {
            "run".to_string()
        };
        let _ = writeln!(o, "{state:<34} {:<22} {} | {} {}", it.source.label(), it.name, it.file, it.args);
    }
    let _ = writeln!(o, "{} item(s), {} would start", items.len(), items.iter().filter(|i| i.will_run()).count());

    let _ = writeln!(o, "\n[hotkeys] (registered only in shell mode, released in game mode)");
    for (k, a) in hotkeys::list() {
        let _ = writeln!(o, "{k:<20} {a:?}");
    }
    let _ = writeln!(o, "\n[other]");
    let _ = writeln!(o, "shell + taskman window: a hidden window of ours (the desktop window once it registers)");
    let _ = writeln!(o, "minimized windows: ARW_HIDE (old arrangement restored on quit)");
    let _ = writeln!(o, "tray host: starts regardless of hide_taskbar; answers icon rects and AppBar calls");
    let _ = writeln!(o, "ms-settings: links -> Aroot Settings; Store links refused; explorer.exe always gets {}", user_folder());
    o
}

/// The menu bar's height in pixels on the primary monitor (as `Bar::configure` makes it).
fn bar_px(cfg: &crate::config::Config) -> i32 {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::HiDpi::*;
    unsafe {
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (cfg.menubar_height * dx as f32 / 96.0).round() as i32
    }
}

pub fn run(args: &[String]) {
    let dir = args
        .iter()
        .position(|a| a == "--shell-dry")
        .and_then(|i| args.get(i + 1))
        .filter(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| crate::config::dir().join("shots"));
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED | windows::Win32::System::Com::COINIT_DISABLE_OLE1DDE);
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let r = report(args);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("shell-dry.txt"), &r);
    for line in r.lines() {
        log(&format!("shell-dry: {line}"));
    }
}
