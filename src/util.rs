//! Small helpers: UTF-16 conversion, `%VAR%`s and the log file.

use std::io::Write;
use std::sync::OnceLock;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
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

/// A string Windows allocated (`CoTaskMemAlloc`), freed. Null or not UTF-16: empty.
pub fn take_pwstr(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _)) };
    s
}

/// Verbose logging is enabled when the AROOT_DEBUG env var is set (read once).
pub fn debug() -> bool {
    static D: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var_os("AROOT_DEBUG").is_some())
}

/// Simple log to %APPDATA%\aroot\aroot.log. Past ~256 KB it rotates to aroot.old.log,
/// so the lines before a problem are never lost. One write per line: threads and processes that
/// log at the same time keep their lines whole.
pub fn log(msg: &str) {
    let dir = crate::config::dir();
    let path = dir.join("aroot.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        // rename replaces an existing aroot.old.log
        let _ = std::fs::rename(&path, dir.join("aroot.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let line = format!("[{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}] {msg}\n", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds);
        let _ = f.write_all(line.as_bytes());
    }
}

/// Text of at most `N` bytes on the stack (what does not fit is cut off).
pub struct Fixed<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> Fixed<N> {
    pub const fn new() -> Self {
        Fixed { buf: [0; N], len: 0 }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl<const N: usize> std::fmt::Write for Fixed<N> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let n = s.len().min(N - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// aroot.log as a wide string, kept from the start for `log_crash`.
static LOG_PATH: OnceLock<Vec<u16>> = OnceLock::new();

pub fn prepare_crash_log() {
    let _ = LOG_PATH.get_or_init(|| wide(&crate::config::dir().join("aroot.log").to_string_lossy()));
}

/// A log line from a process whose heap may be locked or broken: only the stack and the path
/// `prepare_crash_log` kept (nothing is written without it). No rotation.
pub fn log_crash(msg: std::fmt::Arguments) {
    use std::fmt::Write as _;
    use windows::core::PCWSTR;
    use std::os::windows::io::FromRawHandle;
    use windows::Win32::Storage::FileSystem::{CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS};
    let Some(path) = LOG_PATH.get() else { return };
    let mut line = Fixed::<512>::new();
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let _ = write!(line, "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}] ", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds);
    let _ = line.write_fmt(msg);
    let _ = line.write_str("\n");
    unsafe {
        if let Ok(h) = CreateFileW(PCWSTR(path.as_ptr()), FILE_APPEND_DATA.0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, None) {
            let _ = std::fs::File::from_raw_handle(h.0).write_all(line.bytes());
        }
    }
}

/// For a command that prints: Aroot is a windowed program, so a terminal that starts it gives it
/// no console. Takes the terminal's, unless the output already goes somewhere (a pipe, a file).
pub fn console() {
    use windows::Win32::System::Console::*;
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_ok_and(|h| !h.is_invalid() && !h.0.is_null()) {
            return;
        }
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[test]
    fn lines_logged_at_once_stay_whole_and_out_of_the_real_log() {
        let dir = crate::config::dir();
        assert!(std::env::var_os("APPDATA").is_none_or(|a| !dir.starts_with(a)), "{dir:?}");
        std::thread::scope(|s| {
            for t in 0..8 {
                s.spawn(move || (0..40).for_each(|n| log(&format!("whole line {t}/{n} end"))));
            }
        });
        let text = std::fs::read_to_string(dir.join("aroot.log")).unwrap();
        let ours: Vec<&str> = text.lines().filter(|l| l.contains("whole line")).collect();
        assert!(!ours.is_empty());
        for l in ours {
            assert!(l.starts_with("[2") && l.ends_with(" end") && l.matches("whole line").count() == 1, "{l:?}");
        }
    }

    #[test]
    fn fixed_text_is_cut_not_overrun() {
        let mut t = Fixed::<8>::new();
        write!(t, "{:#06x}", 0xABu32).unwrap();
        assert_eq!(t.bytes(), b"0x00ab");
        write!(t, "{}", 12345).unwrap();
        assert_eq!(t.bytes(), b"0x00ab12");
        write!(t, "more").unwrap();
        assert_eq!(t.bytes(), b"0x00ab12");
    }

    #[test]
    fn env_vars_expand() {
        let windir = std::env::var("SystemRoot").unwrap_or_default();
        assert_eq!(expand_env("%SystemRoot%\\x.exe"), format!("{windir}\\x.exe"));
        assert_eq!(expand_env("%NO_SUCH_VAR_AROOT%\\x"), "%NO_SUCH_VAR_AROOT%\\x");
        assert_eq!(expand_env("50% off"), "50% off");
        std::env::set_var("AROOT_TEST_VAR", "X");
        assert_eq!(expand_env("%AROOT_TEST_VAR%\\a %NOPE_NOT_SET% %"), "X\\a %NOPE_NOT_SET% %");
    }
}
