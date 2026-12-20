//! Windows' Open dialog in a process of its own, as Get Info (ADR-030): the dialog loads the
//! shell extensions of other programs, so it runs in `aroot --pick-note …`, a short-lived copy of
//! our exe that writes the chosen path to its standard output, never in Aroot. One at a time; it
//! ends with the Aroot that started it.

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, TryLockError};

use windows::core::{w, Result, HSTRING};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::util::log;

/// The open dialog's process, and its pid (0 = none).
static DIALOG: Mutex<Option<Child>> = Mutex::new(None);
static PID: AtomicU32 = AtomicU32::new(0);
/// No dialog now (`allow`).
static OFF: AtomicBool = AtomicBool::new(false);

fn dialog() -> std::sync::MutexGuard<'static, Option<Child>> {
    DIALOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Let the user choose a Markdown note (the dialog opens where `now` is); `then` gets its path on
/// a worker, and nothing when the dialog is cancelled, one is open already or a game runs.
pub fn note(now: &str, then: impl FnOnce(String) + Send + 'static) {
    let now = if now.is_empty() { "-".to_string() } else { now.to_string() };
    let spawned = std::thread::Builder::new().name("aroot-pick".into()).spawn(move || {
        let out = start(&now);
        // A game began while it started.
        if OFF.load(Ordering::SeqCst) {
            close(&mut dialog());
        }
        let Some(mut out) = out else { return };
        let mut path = String::new();
        // Until the dialog is closed.
        let read = out.read_to_string(&mut path);
        PID.store(0, Ordering::Release);
        let child = dialog().take();
        if let Some(mut c) = child {
            let _ = c.wait();
        }
        if read.is_ok() && !path.is_empty() {
            then(path);
        }
    });
    if let Err(e) = spawned {
        log(&format!("choosing a note: {e}"));
    }
}

fn start(now: &str) -> Option<std::process::ChildStdout> {
    let exe = std::env::current_exe().ok()?;
    let mut d = dialog();
    if d.is_some() || OFF.load(Ordering::SeqCst) {
        return None;
    }
    let args = ["--pick-note", &std::process::id().to_string(), now].map(String::from);
    match Command::new(exe).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW.0).spawn() {
        Ok(mut c) => {
            let out = c.stdout.take();
            PID.store(c.id(), Ordering::Release);
            unsafe {
                let _ = AllowSetForegroundWindow(c.id());
            }
            *d = Some(c);
            out
        }
        Err(e) => {
            log(&format!("choosing a note: not started: {e}"));
            None
        }
    }
}

/// The dialog's process: it is no app in the Dock.
pub fn is_helper(pid: u32) -> bool {
    pid != 0 && PID.load(Ordering::Acquire) == pid
}

/// `on` = false while a game runs: an open dialog closes as if cancelled, and none opens, also one
/// that was asked for just before.
pub fn allow(on: bool) {
    OFF.store(!on, Ordering::SeqCst);
    if !on {
        // (Not waited for on the UI thread: a worker that has the lock is starting one, and looks
        // at `OFF` itself after that.)
        match DIALOG.try_lock() {
            Ok(mut d) => close(&mut d),
            Err(TryLockError::Poisoned(d)) => close(&mut d.into_inner()),
            Err(TryLockError::WouldBlock) => {}
        }
    }
}

fn close(d: &mut Option<Child>) {
    if let Some(c) = d {
        let _ = c.kill();
    }
}

// ---------------------------------------------------------------- the helper

/// `aroot --pick-note <Aroot's pid> <the note now, or ->`
pub fn cli(args: &[String]) {
    let [pid, now] = args else { return };
    let Some(parent) = pid.parse().ok().filter(|p| crate::system::sysinfo::is_aroot_pid(*p)) else { return };
    unsafe {
        let Ok(aroot) = OpenProcess(PROCESS_SYNCHRONIZE, false, parent) else { return };
        let aroot = aroot.0 as isize;
        let watch = std::thread::Builder::new().spawn(move || {
            WaitForSingleObject(windows::Win32::Foundation::HANDLE(aroot as *mut _), INFINITE);
            std::process::exit(0);
        });
        if watch.is_err() {
            return;
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if OleInitialize(None).is_err() {
            return;
        }
        if let Ok(p) = ask(now) {
            let _ = std::io::stdout().write_all(p.as_bytes());
        }
        OleUninitialize();
    }
}

unsafe fn ask(now: &str) -> Result<String> {
    let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    d.SetTitle(w!("Choose a Note with Tasks"))?;
    d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: w!("Markdown notes"), pszSpec: w!("*.md;*.markdown;*.txt") }])?;
    d.SetOptions(d.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_DONTADDTORECENT)?;
    if let Some(dir) = std::path::Path::new(now).parent().filter(|p| p.is_absolute()) {
        if let Ok(i) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(dir.as_os_str()), None) {
            let _ = d.SetFolder(&i);
        }
    }
    // (An error when it is cancelled.)
    d.Show(None)?;
    let name = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let path = name.to_string();
    CoTaskMemFree(Some(name.0 as *const _));
    Ok(path.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (Only refused starts: no dialog opens.)
    #[test]
    fn no_dialog_while_a_game_runs() {
        allow(false);
        assert!(start("-").is_none() && dialog().is_none());
        // A worker is starting one: not waited for.
        let d = dialog();
        allow(false);
        drop(d);
        allow(true);
        assert!(!OFF.load(Ordering::SeqCst));
    }
}
