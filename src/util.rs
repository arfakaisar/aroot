//! Small helpers: UTF-16 conversion and the log file.

use std::io::Write;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Verbose logging is enabled when the AROOT_DEBUG env var is set (read once).
pub fn debug() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var_os("AROOT_DEBUG").is_some())
}

/// Simple log to %APPDATA%\aroot\aroot.log. Past ~256 KB it rotates to aroot.old.log,
/// so the lines before a problem are never lost.
pub fn log(msg: &str) {
    let dir = crate::config::dir();
    let path = dir.join("aroot.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        // rename replaces an existing aroot.old.log
        let _ = std::fs::rename(&path, dir.join("aroot.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let _ = writeln!(
            f,
            "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}] {msg}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        );
    }
}
