//! Windows shell interaction. Plain user-mode APIs only:
//! no DLL injection, no global hooks, no patching of explorer.exe.

use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Security::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Shutdown::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{log, wide};

// ---------------------------------------------------------------- blur (accent)

#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    gradient: u32,
    anim: u32,
}

#[repr(C)]
struct WinCompAttrData {
    attr: u32,
    data: *mut core::ffi::c_void,
    size: usize,
}

type SetWcaFn = unsafe extern "system" fn(HWND, *mut WinCompAttrData) -> BOOL;

/// Blur behind OUR OWN window (the same call TranslucentTB and friends use).
/// kind: 0 = off, 1 = blur, 2 = acrylic.
pub fn set_accent(hwnd: HWND, kind: u32, tint_abgr: u32) {
    unsafe {
        let Ok(user32) = GetModuleHandleW(w!("user32.dll")) else { return };
        let Some(f) = GetProcAddress(user32, s!("SetWindowCompositionAttribute")) else { return };
        let f: SetWcaFn = std::mem::transmute(f);
        let mut policy = AccentPolicy {
            state: match kind {
                2 => 4,
                1 => 3,
                _ => 0,
            },
            flags: 2,
            gradient: tint_abgr,
            anim: 0,
        };
        let mut data = WinCompAttrData {
            attr: 19, // WCA_ACCENT_POLICY
            data: &mut policy as *mut _ as *mut _,
            size: std::mem::size_of::<AccentPolicy>(),
        };
        let _ = f(hwnd, &mut data);
    }
}

pub fn exclude_from_peek(hwnd: HWND) {
    unsafe {
        let on: BOOL = TRUE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &on as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_DISALLOW_PEEK, &on as *const _ as *const _, 4);
    }
}

/// Undo `exclude_from_peek` (the menu bar's travel copy: the desktop switcher skips windows
/// excluded from peek, like it skips tool windows).
pub fn include_in_peek(hwnd: HWND) {
    unsafe {
        let off: BOOL = FALSE;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_EXCLUDED_FROM_PEEK, &off as *const _ as *const _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_DISALLOW_PEEK, &off as *const _ as *const _, 4);
    }
}


// ---------------------------------------------------------------- taskbar

fn state_file() -> std::path::PathBuf {
    crate::config::dir().join("taskbar_state.txt")
}

fn tray_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let (v, shell) = &mut *(lp.0 as *mut (Vec<HWND>, u32));
        let c = crate::system::sysinfo::class_name(h);
        // Never our own tray host window (tray.rs), only Explorer's taskbars (the shell's
        // process when it is known: other programs may use these class names).
        let pid = crate::system::sysinfo::window_pid(h);
        if (c == "Shell_TrayWnd" || c == "Shell_SecondaryTrayWnd") && pid != GetCurrentProcessId() && (*shell == 0 || pid == *shell) {
            v.push(h);
        }
        TRUE
    }
    let mut found = (Vec::new(), crate::system::sysinfo::shell_pid());
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut _ as isize));
    }
    found.0
}

fn primary_tray() -> HWND {
    crate::system::tray::explorer_tray()
}

pub fn hide_taskbar() {
    unsafe {
        let tray = primary_tray();
        if tray.is_invalid() {
            return;
        }
        let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: tray, ..Default::default() };
        let state = SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32;
        // Save the original state only once (an existing file = the previous session crashed).
        // Without a saved original, the auto-hide setting is left alone (it could never be undone).
        let saved = state_file().exists() || std::fs::write(state_file(), state.to_string()).is_ok();
        if !saved {
            log("could not save the taskbar state; leaving taskbar auto-hide unchanged");
        }
        if saved && state & ABS_AUTOHIDE == 0 {
            abd.lParam = LPARAM((state | ABS_AUTOHIDE) as isize);
            SHAppBarMessage(ABM_SETSTATE, &mut abd);
        }
        // The primary taskbar first: hiding it makes Explorer show the secondary ones again
        // (measured with two monitors), so they go after it.
        let _ = ShowWindow(tray, SW_HIDE);
        for t in tray_windows() {
            if t != tray {
                let _ = ShowWindow(t, SW_HIDE);
            }
        }
    }
}

pub fn taskbar_visible() -> bool {
    tray_windows().into_iter().any(|t| unsafe { IsWindowVisible(t).as_bool() })
}

/// A saved original taskbar state is waiting to be restored (aroot hid it and hasn't put it back).
pub fn taskbar_state_saved() -> bool {
    state_file().exists()
}

/// Restore the taskbar to its original state. Safe to call repeatedly (also from crash handlers).
/// The saved state is only discarded once the taskbar exists and confirms it; if Explorer is
/// restarting (or the session is ending) it stays for the next start or `--restore-taskbar`.
pub fn restore_taskbar() {
    unsafe {
        let tray = primary_tray();
        if let Ok(s) = std::fs::read_to_string(state_file()) {
            if tray.is_invalid() {
                log("taskbar not found; keeping its saved state for the next restore");
            } else {
                let orig: u32 = s.trim().parse().unwrap_or(ABS_ALWAYSONTOP);
                let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: tray, ..Default::default() };
                abd.lParam = LPARAM(orig as isize);
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
                let now = SHAppBarMessage(ABM_GETSTATE, &mut abd) as u32;
                if now & ABS_AUTOHIDE == orig & ABS_AUTOHIDE {
                    let _ = std::fs::remove_file(state_file());
                } else {
                    log(&format!("taskbar state not applied (now {now}, wanted {orig}); kept for the next restore"));
                }
            }
        }
        for t in tray_windows() {
            // The tray host (tray.rs) put Explorer's taskbar at the bottom of the z-order.
            let _ = SetWindowPos(t, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            let _ = ShowWindow(t, SW_SHOWNA);
        }
    }
}

/// Last-resort cleanup when aroot is going down abnormally (panic, access violation, stack
/// overflow): give back reserved screen space, the taskbar and the minimize animation.
/// May run on any thread; only touches what the system needs back.
pub fn emergency_restore() {
    restore_min_animation();
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        if crate::system::sysinfo::window_pid(h) == lp.0 as u32 {
            appbar_remove(h);
        }
        TRUE
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(GetCurrentProcessId() as isize));
    }
    restore_taskbar();
    // Other apps' windows as they were (ADR-021); if the record is busy, the next start does it.
    crate::system::winstyle::emergency_revert();
}

// ---------------------------------------------------------------- appbar (reserved screen space)

/// The AppBar windows aroot is calling `SHAppBarMessage` for right now (0 = free slot). The tray
/// host re-shares the answer block of these calls only (`tray::forward_own_appbar`). Lock-free:
/// the crash handler removes AppBars too.
static APPBAR_CALLS: [AtomicIsize; 4] = [const { AtomicIsize::new(0) }; 4];

/// Is aroot inside an AppBar call for `hwnd` at this moment?
pub(crate) fn appbar_call_for(hwnd: HWND) -> bool {
    let h = hwnd.0 as isize;
    h != 0 && APPBAR_CALLS.iter().any(|s| s.load(Ordering::Acquire) == h)
}

/// `SHAppBarMessage` for one of our own AppBars, marked as in flight while it runs.
fn own_appbar_message(msg: u32, abd: &mut APPBARDATA) -> usize {
    let h = abd.hWnd.0 as isize;
    let slot = APPBAR_CALLS.iter().find(|s| s.compare_exchange(0, h, Ordering::AcqRel, Ordering::Relaxed).is_ok());
    let r = unsafe { SHAppBarMessage(msg, abd) };
    if let Some(s) = slot {
        s.store(0, Ordering::Release);
    }
    r
}

pub fn appbar_register(hwnd: HWND, callback: u32) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: callback,
        ..Default::default()
    };
    own_appbar_message(ABM_NEW, &mut abd);
}

pub fn appbar_set(hwnd: HWND, top: bool, mon: RECT, thickness: i32) {
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uEdge: if top { ABE_TOP } else { ABE_BOTTOM },
        rc: mon,
        ..Default::default()
    };
    if top {
        abd.rc.bottom = abd.rc.top + thickness;
    } else {
        abd.rc.top = abd.rc.bottom - thickness;
    }
    own_appbar_message(ABM_QUERYPOS, &mut abd);
    if top {
        abd.rc.bottom = abd.rc.top + thickness;
    } else {
        abd.rc.top = abd.rc.bottom - thickness;
    }
    own_appbar_message(ABM_SETPOS, &mut abd);
}

pub fn appbar_remove(hwnd: HWND) {
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() };
    own_appbar_message(ABM_REMOVE, &mut abd);
}

// ---------------------------------------------------------------- launching & managing windows

pub fn shell_open(file: &str, params: Option<&str>) -> bool {
    // `ms-settings:` pages Aroot's System Settings has a pane for open there (ADR-023); shell
    // mode (ADR-022) also handles Store links and a bare explorer.exe.
    if let Some(r) = crate::shell::intercept_open(file, params) {
        return r;
    }
    open_raw(file, params)
}

/// A Windows page as it is, never redirected into Aroot's System Settings: the rows marked ↗
/// (Windows Settings pages, Windows Security, control panel applets).
pub fn open_windows_page(uri: &str) -> bool {
    if crate::shell::is_shell() && uri.trim().to_lowercase().starts_with("ms-settings:") {
        log(&format!("shell mode: {uri} needs Explorer (the Settings app does not run without it)"));
        return false;
    }
    open_raw(uri, None)
}

fn open_raw(file: &str, params: Option<&str>) -> bool {
    unsafe {
        // The app we start (or the instance it hands over to) may come to the front.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let f = HSTRING::from(file);
        let p = params.map(HSTRING::from);
        // Programs start in their own folder (like Explorer does); .lnk files carry their own.
        let exe = std::path::Path::new(file);
        let dir = exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            .then(|| exe.parent())
            .flatten()
            .filter(|d| d.is_absolute())
            .map(|d| HSTRING::from(d.as_os_str()));
        let r = ShellExecuteW(
            None,
            w!("open"),
            &f,
            p.as_ref().map(|p| PCWSTR(p.as_ptr())).unwrap_or(PCWSTR::null()),
            dir.as_ref().map(|d| PCWSTR(d.as_ptr())).unwrap_or(PCWSTR::null()),
            SW_SHOWNORMAL,
        );
        let ok = r.0 as isize > 32;
        if !ok {
            log(&format!("failed to open {file}"));
        }
        ok
    }
}

fn send_keys(keys: &[(VIRTUAL_KEY, bool)]) {
    let inputs: Vec<INPUT> = keys
        .iter()
        .map(|&(vk, up)| {
            // A real keyboard sends arrows, Ins/Del, Home/End, PgUp/PgDn, Win as extended keys
            // with a scan code. Without them, apps that read the scan code (Chromium, Electron:
            // VS Code, Discord) see Numpad 4 instead of ← and miss shortcuts like Alt+←.
            let ext = matches!(vk.0, 0x21..=0x28 | 0x2D | 0x2E | 0x5B | 0x5C | 0x5D | 0x6F | 0x90 | 0xA3 | 0xA5);
            let scan = unsafe { MapVirtualKeyW(vk.0 as u32, MAPVK_VK_TO_VSC) } as u16;
            let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
            if ext {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: scan,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            }
        })
        .collect();
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Press every key in order, then release in reverse (e.g. [Ctrl, Shift, S]).
pub fn send_combo(vks: &[u16]) {
    let mut seq: Vec<(VIRTUAL_KEY, bool)> = vks.iter().map(|&v| (VIRTUAL_KEY(v), false)).collect();
    seq.extend(vks.iter().rev().map(|&v| (VIRTUAL_KEY(v), true)));
    send_keys(&seq);
}

pub fn toggle_maximize(hwnd: HWND) {
    unsafe {
        let cmd = if IsZoomed(hwnd).as_bool() { SC_RESTORE } else { SC_MAXIMIZE };
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(cmd as usize), LPARAM(0));
    }
}

pub fn wallpaper_path() -> Option<String> {
    let mut buf = [0u16; 520];
    unsafe {
        SystemParametersInfoW(SPI_GETDESKWALLPAPER, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
    }
    let s = crate::util::from_wide(&buf);
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Refresh rates (Hz) of the primary monitor and of the fastest active monitor. With mixed
/// rates the compositor clock follows the fastest one, not the primary (where the dock and the
/// menu bar are).
pub fn monitor_rates() -> (u32, u32) {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(bool, u32)>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
            if EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1 {
                v.push((mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0, dm.dmDisplayFrequency));
            }
        }
        TRUE
    }
    let primary = refresh_rate();
    let mut v: Vec<(bool, u32)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    let fastest = v.iter().map(|m| m.1).max().unwrap_or(primary).max(primary);
    (primary, fastest)
}

/// Every monitor: its rect, its device name without the `\\.\` prefix (`DISPLAY2`, stable while
/// the display stays on the same output) and whether it is the primary.
pub fn monitor_names() -> Vec<(RECT, String, bool)> {
    unsafe extern "system" fn add(h: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(RECT, String, bool)>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let name = crate::util::from_wide(&mi.szDevice);
            v.push((mi.monitorInfo.rcMonitor, name.trim_start_matches(r"\\.\").to_ascii_uppercase(), mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0));
        }
        TRUE
    }
    let mut v: Vec<(RECT, String, bool)> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// Refresh rate of the primary monitor (Hz).
pub fn refresh_rate() -> u32 {
    unsafe {
        let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() && dm.dmDisplayFrequency > 1 {
            dm.dmDisplayFrequency
        } else {
            60
        }
    }
}


/// Bring a minimized window back the way the taskbar does: `WM_SYSCOMMAND` / `SC_RESTORE`
/// (some apps, e.g. frameless Qt windows, ignore `ShowWindow(SW_RESTORE)` and stay minimized,
/// so the Dock's genie played and nothing came back). A hung app can't read its queue: then the
/// system restores it (`ShowWindowAsync` works on hung windows). Posted, never waited on.
pub fn restore_window(hwnd: HWND) {
    unsafe {
        if !IsIconic(hwnd).as_bool() {
            return;
        }
        if IsHungAppWindow(hwnd).as_bool() || PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_RESTORE as usize), LPARAM(0)).is_err() {
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
        }
    }
}

pub fn activate_window(hwnd: HWND) {
    unsafe {
        restore_window(hwnd);
        if SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd {
            return;
        }
        // The foreground lock refused (aroot didn't get the last input, e.g. the pointer moved on
        // during the genie). No ALT tap: that puts apps with a menu into menu mode (they then
        // wait for a key or click). Instead: a zero-length mouse move (no visible effect) makes
        // aroot the last input source, then retry.
        let nudge = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: MOUSEEVENTF_MOVE, time: 0, dwExtraInfo: 0 } },
        };
        SendInput(&[nudge], std::mem::size_of::<INPUT>() as i32);
        if SetForegroundWindow(hwnd).as_bool() && GetForegroundWindow() == hwnd {
            return;
        }
        // Last resort: share the input state with the current foreground thread for a moment.
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        if fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool() {
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

pub fn minimize_window(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0));
    }
}

/// Original "animate windows when minimizing" value while aroot has it switched off (-1 = untouched).
static ORIG_MIN_ANIMATE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

fn min_animate(set: Option<i32>) -> i32 {
    unsafe {
        let mut ai = ANIMATIONINFO { cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32, iMinAnimate: 0 };
        let p = Some(&mut ai as *mut _ as *mut core::ffi::c_void);
        match set {
            None => {
                let _ = SystemParametersInfoW(SPI_GETANIMATION, ai.cbSize, p, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            }
            Some(v) => {
                ai.iMinAnimate = v;
                // Flags 0: this session only (never written to the profile), so even a crash
                // can't leave the setting changed after the next sign-in.
                let _ = SystemParametersInfoW(SPI_SETANIMATION, ai.cbSize, p, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
            }
        }
        ai.iMinAnimate
    }
}

/// The genie replaces the Windows minimize/restore zoom, so switch the latter off.
pub fn disable_min_animation() {
    let cur = min_animate(None);
    if cur != 0 && ORIG_MIN_ANIMATE.load(std::sync::atomic::Ordering::Relaxed) < 0 {
        ORIG_MIN_ANIMATE.store(cur, std::sync::atomic::Ordering::Relaxed);
        min_animate(Some(0));
    }
}

/// Put the Windows minimize animation back (safe to call repeatedly, also from the panic hook).
pub fn restore_min_animation() {
    let orig = ORIG_MIN_ANIMATE.swap(-1, std::sync::atomic::Ordering::Relaxed);
    if orig > 0 {
        min_animate(Some(orig));
    }
}

pub fn close_window(hwnd: HWND) {
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

// ---------------------------------------------------------------- theme, dark menus, EcoQoS

pub fn system_dark_mode() -> bool {
    let mut v: u32 = 1;
    let mut size = 4u32;
    unsafe {
        let r = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        );
        r == ERROR_SUCCESS && v == 0
    }
}

/// Right-click menus follow the theme (uxtheme ordinals 135/136, own process only).
pub fn set_menu_theme(dark: bool) {
    unsafe {
        let Ok(ux) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(f) = GetProcAddress(ux, PCSTR(135 as *const u8)) {
            let f: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(if dark { 2 } else { 3 });
        }
        if let Some(f) = GetProcAddress(ux, PCSTR(136 as *const u8)) {
            let f: unsafe extern "system" fn() = std::mem::transmute(f);
            f();
        }
    }
}

pub fn enable_eco_mode() {
    set_eco_mode(true);
}

/// EcoQoS + low memory priority: Windows schedules aroot on E-cores, and its
/// memory is the first to be trimmed when a game needs RAM. Off = back to the system default.
pub fn set_eco_mode(on: bool) {
    unsafe {
        let st = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            // ControlMask 0 hands the decision back to Windows (not forced high QoS).
            ControlMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
            StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &st as *const _ as *const _,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        let mp = MEMORY_PRIORITY_INFORMATION { MemoryPriority: if on { MEMORY_PRIORITY_LOW } else { MEMORY_PRIORITY_NORMAL } };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessMemoryPriority,
            &mp as *const _ as *const _,
            std::mem::size_of::<MEMORY_PRIORITY_INFORMATION>() as u32,
        );
    }
}

// ---------------------------------------------------------------- autostart

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

/// "Open at Login" is on only when the Run entry starts this very exe (not an old copy elsewhere).
pub fn autostart_enabled() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            w!("aroot"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if r != ERROR_SUCCESS {
        return false;
    }
    let value = crate::util::from_wide(&buf);
    let value = value.trim();
    // `"C:\path\aroot.exe" args` or an unquoted path.
    let cmd = match value.strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => value,
    };
    cmd.trim().eq_ignore_ascii_case(&exe.to_string_lossy())
}

pub fn set_autostart(on: bool) {
    unsafe {
        // Drop the pre-rebrand entry so only one copy ever starts.
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("DockBar"));
        if on {
            let exe = match std::env::current_exe() {
                Ok(p) => p.to_string_lossy().into_owned(),
                Err(e) => {
                    log(&format!("autostart: cannot find own exe: {e}"));
                    return;
                }
            };
            let v = wide(&format!("\"{exe}\""));
            let _ = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN_KEY,
                w!("aroot"),
                REG_SZ.0,
                Some(v.as_ptr() as *const _),
                (v.len() * 2) as u32,
            );
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("aroot"));
        }
    }
}

// ---------------------------------------------------------------- power

fn enable_shutdown_privilege() {
    unsafe {
        let mut tok = HANDLE::default();
        if let Err(e) = OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) {
            log(&format!("shutdown privilege: cannot open token: {e}"));
            return;
        }
        let mut luid = LUID::default();
        if LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid).is_ok() {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            // Succeeds even when the privilege isn't held; that case is only in the last error.
            let r = AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None);
            if r.is_err() || GetLastError() == ERROR_NOT_ALL_ASSIGNED {
                log("shutdown privilege not granted to this account");
            }
        }
        let _ = CloseHandle(tok);
    }
}

/// Modern Standby (S0 low power idle): the PC has no S3 sleep for SetSuspendState.
fn modern_standby() -> bool {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    unsafe { GetPwrCapabilities(&mut caps) && caps.AoAc }
}

pub fn sleep() {
    if !modern_standby() {
        enable_shutdown_privilege();
        // Returns after the PC wakes up again.
        if unsafe { SetSuspendState(false, false, false) } {
            return;
        }
        log(&format!("SetSuspendState failed: {:?}", unsafe { GetLastError() }));
    }
    // On Modern Standby PCs, switching the display off is how standby is entered (same as the
    // display idle timeout). DefWindowProc on our own window, so nothing is broadcast.
    unsafe extern "system" fn first(h: HWND, lp: LPARAM) -> BOOL {
        *(lp.0 as *mut HWND) = h;
        FALSE
    }
    let mut own = HWND::default();
    unsafe {
        let _ = EnumThreadWindows(GetCurrentThreadId(), Some(first), LPARAM(&mut own as *mut _ as isize));
        if own.is_invalid() {
            log("sleep: no window to turn the display off with");
            return;
        }
        let _ = DefWindowProcW(own, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2));
    }
}

/// "Fast startup" (hybrid shutdown) as configured in Power Options; Start's Shut Down honors it.
fn fast_startup_enabled() -> bool {
    let mut v: u32 = 0;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Power"),
            w!("HiberbootEnabled"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        ) == ERROR_SUCCESS
            && v == 1
    }
}

pub fn exit_windows(flags: EXIT_WINDOWS_FLAGS) {
    enable_shutdown_privilege();
    let reason = SHUTDOWN_REASON(SHTDN_REASON_MAJOR_OTHER.0 | SHTDN_REASON_MINOR_OTHER.0 | SHTDN_REASON_FLAG_PLANNED.0);
    let shutdown = flags.0 & EWX_SHUTDOWN.0 != 0 && flags.0 & EWX_REBOOT.0 == 0;
    unsafe {
        if shutdown && fast_startup_enabled() {
            if ExitWindowsEx(flags | EWX_HYBRID_SHUTDOWN, reason).is_ok() {
                return;
            }
            log("hybrid shutdown refused; doing a full shutdown");
        }
        if let Err(e) = ExitWindowsEx(flags, reason) {
            log(&format!("ExitWindowsEx({:#x}) failed: {e}", flags.0));
        }
    }
}

pub fn lock() {
    unsafe {
        let _ = LockWorkStation();
    }
}

/// A Restart / Shut Down / Log Out confirmation is on screen (only one at a time).
static CONFIRM_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Restart, Shut Down or Log Out (`flags` as for `exit_windows`) after asking, in macOS words,
/// with the verb on the default button. The dialog runs on its own thread: a modal loop on the
/// UI thread would stall aroot's animation loop while it is open.
pub fn confirm_exit(flags: EXIT_WINDOWS_FLAGS) {
    if CONFIRM_OPEN.swap(true, Ordering::Relaxed) {
        return;
    }
    let bits = flags.0;
    let spawned = std::thread::Builder::new().name("aroot-confirm".into()).spawn(move || {
        let flags = EXIT_WINDOWS_FLAGS(bits);
        let (question, verb) = if bits & EWX_REBOOT.0 != 0 {
            ("Are you sure you want to restart your computer now?", "Restart")
        } else if bits & EWX_SHUTDOWN.0 != 0 {
            ("Are you sure you want to shut down your computer now?", "Shut Down")
        } else {
            ("Are you sure you want to quit all apps and log out now?", "Log Out")
        };
        let ok = unsafe { task_dialog(question, verb) }.unwrap_or_else(|| unsafe {
            MessageBoxW(None, &HSTRING::from(question), w!("Aroot"), MB_OKCANCEL | MB_ICONQUESTION | MB_TOPMOST | MB_SETFOREGROUND) == IDOK
        });
        CONFIRM_OPEN.store(false, Ordering::Relaxed);
        if ok {
            exit_windows(flags);
        }
    });
    if spawned.is_err() {
        CONFIRM_OPEN.store(false, Ordering::Relaxed);
    }
}

/// `question` with a `verb` button (default) and Cancel, as a task dialog. aroot has no
/// manifest, so comctl32 v6 (the only one with TaskDialogIndirect) is loaded through the
/// activation context shell32.dll carries for it (resource 124), on this thread only.
/// None = no task dialog available (the caller falls back to a message box).
unsafe fn task_dialog(question: &str, verb: &str) -> Option<bool> {
    use windows::Win32::System::ApplicationInstallationAndServicing::{ActivateActCtx, CreateActCtxW, DeactivateActCtx, ReleaseActCtx, ACTCTXW};
    use windows::Win32::UI::Controls::*;
    type TaskDialogIndirectFn = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;
    unsafe extern "system" fn on_event(hwnd: HWND, msg: TASKDIALOG_NOTIFICATIONS, _wp: WPARAM, _lp: LPARAM, _data: isize) -> HRESULT {
        if msg == TDN_CREATED {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(hwnd);
        }
        S_OK
    }
    let mut sys = [0u16; 260];
    let n = windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut sys)) as usize;
    if n == 0 || n >= sys.len() {
        return None;
    }
    let src = HSTRING::from(format!("{}\\shell32.dll", String::from_utf16_lossy(&sys[..n])));
    let ctx = ACTCTXW {
        cbSize: std::mem::size_of::<ACTCTXW>() as u32,
        dwFlags: 0x8, // ACTCTX_FLAG_RESOURCE_NAME_VALID
        lpSource: PCWSTR(src.as_ptr()),
        lpResourceName: PCWSTR(124 as *const u16),
        ..Default::default()
    };
    let actx = CreateActCtxW(&ctx).ok()?;
    let mut cookie = 0usize;
    if ActivateActCtx(Some(actx), &mut cookie).is_err() {
        ReleaseActCtx(actx);
        return None;
    }
    let result = (|| {
        let lib = LoadLibraryW(w!("comctl32.dll")).ok()?;
        let f: TaskDialogIndirectFn = std::mem::transmute(GetProcAddress(lib, s!("TaskDialogIndirect"))?);
        let (q, v) = (HSTRING::from(question), HSTRING::from(verb));
        let buttons = [TASKDIALOG_BUTTON { nButtonID: 100, pszButtonText: PCWSTR(v.as_ptr()) }];
        let cfg = TASKDIALOGCONFIG {
            cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
            dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
            dwCommonButtons: TDCBF_CANCEL_BUTTON,
            pszWindowTitle: w!("Aroot"),
            pszMainInstruction: PCWSTR(q.as_ptr()),
            cButtons: buttons.len() as u32,
            pButtons: buttons.as_ptr(),
            nDefaultButton: 100,
            pfCallback: Some(on_event),
            ..Default::default()
        };
        let mut pressed = 0i32;
        f(&cfg, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut()).ok().ok()?;
        Some(pressed == 100)
    })();
    let _ = DeactivateActCtx(0, cookie);
    ReleaseActCtx(actx);
    result
}

/// Posted to the app's control window when a Recycle Bin operation finished on its worker
/// (the dock's Trash icon re-checks full / empty).
pub const WM_APP_TRASH: u32 = WM_APP + 63;

/// Empty Trash (Windows asks first, as usual), on a worker thread: the shell's confirmation,
/// progress and the deletion itself never hold up the UI thread.
pub fn empty_recycle_bin(notify: HWND) {
    let notify = notify.0 as isize;
    let _ = super::spawn_com("aroot-trash", true, move || unsafe {
        let _ = SHEmptyRecycleBinW(None, PCWSTR::null(), 0);
        let _ = PostMessageW(Some(HWND(notify as *mut _)), WM_APP_TRASH, WPARAM(0), LPARAM(0));
    });
}

// ---------------------------------------------------------------- menu helpers

/// About <App>: the exe's Properties dialog on its Details tab (product, version, copyright),
/// exactly what an About window would show (HIG Menu Bar B6).
pub fn show_properties(path: &str) {
    unsafe {
        let p = HSTRING::from(path);
        let _ = SHObjectProperties(None, SHOP_FILEPATH, &p, w!("Details"));
    }
}

/// Last Recent Items scan: (Recent folder's modification time, n, result).
type RecentCache = Option<(std::time::SystemTime, usize, Vec<(String, String)>)>;
static RECENT: std::sync::Mutex<RecentCache> = std::sync::Mutex::new(None);

/// Recently opened files (Windows' Recent folder), newest first: (name, .lnk path). The folder
/// holds hundreds of shortcuts: it is only scanned again when its modification time changed.
pub fn recent_items(n: usize) -> Vec<(String, String)> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = std::path::Path::new(&appdata).join("Microsoft\\Windows\\Recent");
    let stamp = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
    if let (Some(t), Ok(c)) = (stamp, RECENT.lock()) {
        if let Some((ct, cn, v)) = c.as_ref() {
            if *ct == t && *cn == n {
                return v.clone();
            }
        }
    }
    let v = scan_recent(&dir, n);
    if let (Some(t), Ok(mut c)) = (stamp, RECENT.lock()) {
        *c = Some((t, n, v.clone()));
    }
    v
}

fn scan_recent(dir: &std::path::Path, n: usize) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(std::time::SystemTime, String, String)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| {
            let t = e.metadata().ok()?.modified().ok()?;
            let p = e.path();
            let name = p.file_stem()?.to_string_lossy().into_owned();
            // URI activations (ms-gamingoverlay--…, app protocol links) are not documents.
            let l = name.to_lowercase();
            if l.starts_with("ms-") || l.contains("--") || l.contains('=') {
                return None;
            }
            Some((t, name, p.to_string_lossy().into_owned()))
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().take(n).map(|(_, n, p)| (n, p)).collect()
}

/// "Clear Menu" of Recent Items: Windows' own call to clear the recent documents list.
pub fn clear_recent() {
    unsafe {
        SHAddToRecentDocs(SHARD_PIDL.0 as u32, None);
    }
}

/// The signed-in user's display name (falls back to the account name).
pub fn user_display_name() -> String {
    use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameDisplay};
    unsafe {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        if GetUserNameExW(NameDisplay, Some(PWSTR(buf.as_mut_ptr())), &mut len) {
            let s = crate::util::from_wide(&buf);
            if !s.trim().is_empty() {
                return s;
            }
        }
    }
    std::env::var("USERNAME").unwrap_or_default()
}

fn startup_dir() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(std::path::Path::new(&appdata).join("Microsoft\\Windows\\Start Menu\\Programs\\Startup"))
}

fn link_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    format!("{}.lnk", clean.trim())
}

/// The program a Run command starts: `"C:\a b\x.exe" args`, `C:\a b\x.exe args` (unquoted,
/// up to ".exe"), or the first word.
fn run_command_program(cmd: &str) -> &str {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return rest.split('"').next().unwrap_or(rest).trim();
    }
    // ASCII lowering keeps byte positions, so the index is valid in `cmd`.
    match cmd.to_ascii_lowercase().find(".exe") {
        Some(i) => &cmd[..i + 4],
        None => cmd.split_whitespace().next().unwrap_or(""),
    }
}

/// Does the Run command `cmd` start `exe` (a full path; a bare file name matches by name)?
fn run_command_starts(cmd: &str, exe: &str) -> bool {
    let norm = |s: &str| s.trim().replace('/', "\\").to_lowercase();
    let (prog, exe) = (norm(run_command_program(cmd)), norm(exe));
    if prog.is_empty() || exe.is_empty() {
        return false;
    }
    if exe.contains('\\') {
        prog == exe
    } else {
        prog.rsplit('\\').next() == Some(exe.as_str())
    }
}

/// `%VAR%`s expanded (REG_EXPAND_SZ values); unknown ones stay as they are.
fn expand_env(s: &str) -> String {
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

/// Values of HKCU\...\Run whose command starts `exe` and that Task Manager hasn't disabled.
fn run_values_for(exe: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        // Grown when a value is bigger (long command lines): never stop at ERROR_MORE_DATA.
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
                    i += 1; // absurdly large: skip it
                    continue;
                }
                // Value names are at most 16383 characters.
                name.resize(16384, 0);
                data.resize((dlen as usize).max(data.len() * 2).min(1 << 20), 0);
                continue;
            }
            if r != ERROR_SUCCESS {
                break;
            }
            i += 1;
            if ty != REG_SZ.0 && ty != REG_EXPAND_SZ.0 {
                continue;
            }
            let wide: Vec<u16> = data[..dlen as usize].as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
            let mut cmd = crate::util::from_wide(&wide);
            if ty == REG_EXPAND_SZ.0 {
                cmd = expand_env(&cmd);
            }
            if run_command_starts(&cmd, exe) {
                let vname = String::from_utf16_lossy(&name[..nlen as usize]);
                if !startup_disabled(&vname) {
                    out.push(vname);
                }
            }
        }
        let _ = RegCloseKey(key);
    }
    out
}

/// Task Manager's "Startup apps" switch (StartupApproved\Run: odd first byte = disabled).
fn startup_disabled(value: &str) -> bool {
    let mut data = [0u8; 12];
    let mut len = data.len() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run"),
            &HSTRING::from(value),
            RRF_RT_REG_BINARY,
            None,
            Some(data.as_mut_ptr() as *mut _),
            Some(&mut len),
        ) == ERROR_SUCCESS
            && len > 0
            && data[0] & 1 == 1
    }
}

/// Dock > Options > Open at Login: our Startup-folder shortcut, or the app's own Run entry for
/// one of `exes` (the app's real program files, never a .lnk pin).
pub fn login_item_enabled(name: &str, exes: &[String]) -> bool {
    if startup_dir().is_some_and(|d| d.join(link_name(name)).exists()) {
        return true;
    }
    exes.iter().any(|e| !run_values_for(e).is_empty())
}

/// Turn Open at Login on (a shortcut in the Startup folder) or off (that shortcut and any
/// HKCU Run entry that starts one of `exes`). `target` = a path or "shell:AppsFolder\<AUMID>";
/// a .lnk target is copied as it is (it keeps its arguments and start folder).
pub fn set_login_item(name: &str, target: &str, exes: &[String], on: bool) {
    let Some(dir) = startup_dir() else { return };
    let lnk = dir.join(link_name(name));
    if !on {
        let _ = std::fs::remove_file(&lnk);
        for e in exes {
            for v in run_values_for(e) {
                unsafe {
                    let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, &HSTRING::from(v.as_str()));
                }
            }
        }
        return;
    }
    if target.to_lowercase().ends_with(".lnk") && std::fs::copy(target, &lnk).is_ok() {
        return;
    }
    unsafe {
        use windows::Win32::System::Com::*;
        let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) else { return };
        let ok = if target.to_lowercase().starts_with("shell:") {
            let mut pidl: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(target), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
                let r = link.SetIDList(pidl).is_ok();
                CoTaskMemFree(Some(pidl as *const _));
                r
            } else {
                false
            }
        } else {
            link.SetPath(&HSTRING::from(target)).is_ok()
        };
        if !ok {
            log(&format!("open at login: cannot make a shortcut for {target}"));
            return;
        }
        if let Ok(pf) = link.cast::<IPersistFile>() {
            if let Err(e) = pf.Save(&HSTRING::from(lnk.as_os_str()), true) {
                log(&format!("open at login: save failed: {e}"));
            }
        }
    }
}

/// Window > Move & Resize > Center: same size, centred in its monitor's work area.
pub fn center_window(hwnd: HWND) {
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return;
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let wa = mi.rcWork;
        let x = wa.left + ((wa.right - wa.left) - w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - h) / 2;
        let _ = SetWindowPos(hwnd, None, x, y.max(wa.top), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Where `tile_window` puts a window (Window > Move & Resize).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tile {
    Left,
    Right,
    /// The whole work area, without the maximized state (macOS "Fill").
    Fill,
}

/// Move a window to the left or right half of its monitor's work area, or fill it: directly,
/// with no keystrokes, so it acts on exactly this window. The invisible resize border Windows
/// adds around the visible frame is accounted for, so the visible edges meet the work area.
pub fn tile_window(hwnd: HWND, tile: Tile) {
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return;
        }
        // Visible frame vs window rect: the difference is the invisible border.
        let mut f = r;
        let _ = DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32);
        let (bl, bt, br, bb) = ((f.left - r.left).max(0), (f.top - r.top).max(0), (r.right - f.right).max(0), (r.bottom - f.bottom).max(0));
        let wa = mi.rcWork;
        let mid = wa.left + (wa.right - wa.left) / 2;
        let (l, rr) = match tile {
            Tile::Left => (wa.left, mid),
            Tile::Right => (mid, wa.right),
            Tile::Fill => (wa.left, wa.right),
        };
        let (x, y) = (l - bl, wa.top - bt);
        let (w, h) = (rr - l + bl + br, wa.bottom - wa.top + bt + bb);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// What a drop on the dock does with the files.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileOp {
    /// To the Recycle Bin (undoable, Windows asks as usual).
    Trash,
    Copy,
    Move,
}

/// Files dropped on the dock: to the Recycle Bin, or copied / moved into `folder`. Runs on a
/// worker thread (the shell's dialogs and the copy itself never hold up the UI thread);
/// `notify` gets `WM_APP_TRASH` when the Recycle Bin may have changed.
pub fn file_op(files: Vec<String>, folder: Option<String>, op: FileOp, notify: HWND) {
    if files.is_empty() {
        return;
    }
    let notify = notify.0 as isize;
    let _ = super::spawn_com("aroot-fileop", true, move || unsafe {
        let mut from: Vec<u16> = Vec::new();
        for f in &files {
            from.extend(f.encode_utf16());
            from.push(0);
        }
        from.push(0);
        let to: Vec<u16> = folder.as_deref().map(|d| d.encode_utf16().chain([0, 0]).collect()).unwrap_or_default();
        let mut sh = SHFILEOPSTRUCTW {
            wFunc: match op {
                FileOp::Trash => FO_DELETE,
                FileOp::Copy => FO_COPY,
                FileOp::Move => FO_MOVE,
            },
            pFrom: PCWSTR(from.as_ptr()),
            pTo: if op == FileOp::Trash { PCWSTR::null() } else { PCWSTR(to.as_ptr()) },
            fFlags: FOF_ALLOWUNDO.0 as u16,
            ..Default::default()
        };
        let r = SHFileOperationW(&mut sh);
        if r != 0 {
            log(&format!("dock drop: file operation failed ({r})"));
        }
        if op == FileOp::Trash {
            let _ = PostMessageW(Some(HWND(notify as *mut _)), WM_APP_TRASH, WPARAM(0), LPARAM(0));
        }
    });
}

/// Are `a` and `b` on the same volume? (A drop into a folder moves then, like Explorer.)
pub fn same_volume(a: &str, b: &str) -> bool {
    let root = |p: &str| -> Option<String> {
        let mut buf = [0u16; 260];
        unsafe { windows::Win32::Storage::FileSystem::GetVolumePathNameW(&HSTRING::from(p), &mut buf).ok()? };
        Some(crate::util::from_wide(&buf).to_lowercase())
    };
    matches!((root(a), root(b)), (Some(x), Some(y)) if x == y)
}

/// Open `files` with a Store app (`aumid`), on a worker thread: `ActivateForFile` may take a
/// moment while the app starts.
pub fn open_files_with_app(aumid: String, files: Vec<String>) {
    let _ = super::spawn_com("aroot-openwith", true, move || unsafe {
        use windows::Win32::System::Com::*;
        let mut pidls: Vec<*const windows::Win32::UI::Shell::Common::ITEMIDLIST> = Vec::new();
        for f in &files {
            let mut pidl: *mut windows::Win32::UI::Shell::Common::ITEMIDLIST = std::ptr::null_mut();
            if SHParseDisplayName(&HSTRING::from(f.as_str()), None, &mut pidl, 0, None).is_ok() && !pidl.is_null() {
                pidls.push(pidl);
            }
        }
        let r = (|| -> Result<u32> {
            let items = SHCreateShellItemArrayFromIDLists(&pidls)?;
            let mgr: IApplicationActivationManager = CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)?;
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            mgr.ActivateForFile(&HSTRING::from(aumid.as_str()), &items, w!("open"))
        })();
        if let Err(e) = r {
            log(&format!("dock drop: {aumid} cannot open the files: {e}"));
        }
        for p in pidls {
            CoTaskMemFree(Some(p as *const _));
        }
    });
}

/// The user's Downloads folder (wherever it was moved to).
pub fn downloads_dir() -> Option<String> {
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// Newest entries of a folder for a Dock stack: (name, full path), newest first.
pub fn stack_entries(dir: &str, n: usize) -> Vec<(String, String)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(std::time::SystemTime, String, String)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let l = name.to_lowercase();
            if l == "desktop.ini" || l.starts_with('.') || l.ends_with(".crdownload") || l.ends_with(".part") || l.ends_with(".tmp") {
                return None;
            }
            let t = e.metadata().ok()?.modified().ok()?;
            Some((t, name, e.path().to_string_lossy().into_owned()))
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.0));
    v.into_iter().take(n).map(|(_, n, p)| (n, p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_commands_match_the_exact_program() {
        let exe = "C:\\Program Files\\App\\app.exe";
        assert!(run_command_starts("\"C:\\Program Files\\App\\app.exe\" --min", exe));
        assert!(run_command_starts("C:\\Program Files\\App\\APP.EXE --min", exe));
        assert!(run_command_starts("C:/Program Files/App/app.exe", exe));
        // A path that only contains ours, another program that passes ours as an argument.
        assert!(!run_command_starts("\"C:\\Program Files\\App\\app.exe.bak\"", exe));
        assert!(!run_command_starts("\"C:\\Program Files\\App\\app.exe2\"", exe));
        assert!(!run_command_starts("\"C:\\Tools\\launch.exe\" \"C:\\Program Files\\App\\app.exe\"", exe));
        assert!(!run_command_starts("D:\\Program Files\\App\\app.exe", exe));
        // A bare file name matches by name only.
        assert!(run_command_starts("\"C:\\x\\app.exe\" -s", "app.exe"));
        assert!(!run_command_starts("\"C:\\x\\myapp.exe\"", "app.exe"));
        assert!(!run_command_starts("", exe));
    }

    #[test]
    fn env_vars_expand() {
        let windir = std::env::var("SystemRoot").unwrap_or_default();
        assert_eq!(expand_env("%SystemRoot%\\x.exe"), format!("{windir}\\x.exe"));
        assert_eq!(expand_env("%NO_SUCH_VAR_AROOT%\\x"), "%NO_SUCH_VAR_AROOT%\\x");
        assert_eq!(expand_env("50% off"), "50% off");
    }
}
