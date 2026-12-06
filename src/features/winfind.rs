//! Finding windows from the command line (`aroot --focus`), plus JSON string fields.
//! A Toolhelp snapshot gives process names: no process handles are opened.

use std::collections::HashMap;

use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;

// ---------------------------------------------------------------- JSON (string fields)

/// The string value of a top-level `"key": "…"` (escapes decoded); `None` for invalid JSON.
pub fn json_str(json: &str, key: &str) -> Option<String> {
    crate::system::json::parse(json).ok()?.get(key)?.str().map(str::to_string)
}

// ---------------------------------------------------------------- window lookup (client side)

/// pid -> (parent pid, lower-case exe name), from a Toolhelp snapshot (no process handles).
pub fn processes() -> HashMap<u32, (u32, String)> {
    let mut map = HashMap::new();
    crate::system::sysinfo::each_process(|pid, parent, exe| {
        map.insert(pid, (parent, exe.to_lowercase()));
    });
    map
}

/// Visible, unowned, titled top-level windows with their pid.
pub fn top_windows() -> Vec<(HWND, u32, String)> {
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let v = &mut *(lp.0 as *mut Vec<(HWND, u32, String)>);
        if IsWindowVisible(h).as_bool() && GetWindow(h, GW_OWNER).map(|o| o.is_invalid()).unwrap_or(true) {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            if ex & WS_EX_TOOLWINDOW.0 == 0 {
                let mut buf = [0u16; 512];
                let n = GetWindowTextW(h, &mut buf);
                if n > 0 {
                    let mut pid = 0u32;
                    GetWindowThreadProcessId(h, Some(&mut pid));
                    v.push((h, pid, String::from_utf16_lossy(&buf[..n as usize])));
                }
            }
        }
        BOOL(1)
    }
    let mut v: Vec<(HWND, u32, String)> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}


/// A visible top-level window by exe name ("RobloxStudioBeta", "obs64.exe") or title fragment.
pub fn find_window(query: &str) -> Option<HWND> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    // A window handle (decimal or 0x hex), e.g. from `--which-terminal`.
    let num = q.strip_prefix("0x").map_or_else(|| q.parse::<isize>().ok(), |hx| isize::from_str_radix(hx, 16).ok());
    if let Some(h) = num.map(|n| HWND(n as *mut _)).filter(|&h| unsafe { IsWindow(Some(h)).as_bool() }) {
        return Some(h);
    }
    let q_exe = q.trim_end_matches(".exe").to_string();
    let procs = processes();
    let wins = top_windows();
    let by_exe = wins.iter().find(|(_, pid, _)| procs.get(pid).is_some_and(|(_, n)| n.to_lowercase().trim_end_matches(".exe") == q_exe));
    by_exe.or_else(|| wins.iter().find(|(_, _, t)| t.to_lowercase().contains(&q))).map(|(h, _, _)| *h)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_fields() {
        let j = r#"{"id":"abc","cwd":"C:/Work/Projects/my-game","event": "Saved","message":"Press \"OK\" to go on"}"#;
        assert_eq!(json_str(j, "id").as_deref(), Some("abc"));
        assert_eq!(json_str(j, "cwd").as_deref(), Some("C:/Work/Projects/my-game"));
        assert_eq!(json_str(j, "event").as_deref(), Some("Saved"));
        assert!(json_str(j, "message").unwrap().contains("\"OK\""));
        assert_eq!(json_str(j, "missing"), None);
    }
}
