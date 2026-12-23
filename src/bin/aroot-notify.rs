//! aroot-notify.exe: Aroot's notification helper (vault: Notification Takeover, ADR-023).
//!
//! Only this small exe carries the `<msix>` manifest element, so only it runs with Aroot's
//! package identity (`aroot --identity install`): `UserNotificationListener` needs one, and
//! keeping it out of aroot.exe means nothing Aroot starts (apps from the Dock, Spotlight, the
//! desktop) can ever run inside that package.
//!
//!   aroot-notify --status                 identity + listener access (key=value lines)
//!   aroot-notify --request-access         asks Windows (its consent prompt), prints the answer
//!   aroot-notify --listen <hwnd> <pid> <token>
//!                                         Aroot starts it: every toast that comes in is sent to
//!                                         Aroot (with the token in front); ends with Aroot (or
//!                                         WM_CLOSE)
//!
//! Safety (vault: Game and Anti-cheat Safety): no polling. The listener's `NotificationChanged`
//! event wakes it; otherwise the thread sleeps in `MsgWaitForMultipleObjects` on Aroot's
//! process (its parent, never a game). It reads toasts and removes the ones Aroot asks for;
//! it launches nothing.

#![windows_subsystem = "windows"]

#[path = "../system/toast_wire.rs"]
#[allow(dead_code)]
mod wire;

use std::sync::mpsc;
use std::time::Duration;

use windows::core::*;
use windows::Foundation::{Size, TypedEventHandler};
use windows_future::{AsyncOperationCompletedHandler, AsyncStatus, IAsyncOperation};
use windows::Storage::Streams::{DataReader, IRandomAccessStreamWithContentType};
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, UserNotification, UserNotificationChangedEventArgs};
use windows::Win32::Foundation::*;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
use std::collections::HashSet;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::Mutex;
use windows::ApplicationModel::Background::{BackgroundTaskBuilder, BackgroundTaskRegistration, UserNotificationChangedTrigger};
use windows::UI::Notifications::NotificationKinds;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, INFINITE, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // The consent prompt is asked from a UI thread (single-threaded apartment that pumps
    // messages); listening and the status use the multithreaded one.
    let sta = args.get(1).is_some_and(|a| a == "--request-access");
    unsafe {
        let _ = CoInitializeEx(None, if sta { COINIT_APARTMENTTHREADED } else { COINIT_MULTITHREADED });
    }
    let code = match args.get(1).map(|s| s.as_str()) {
        Some("--status") => {
            println!("identity={}\naccess={}", package().unwrap_or_else(|| "none".into()), access_text(access()));
            0
        }
        Some("--request-access") => request_access(),
        Some("--bg-probe") => bg_probe(args.get(2).map(|s| s.as_str()).unwrap_or("bg-probe.txt")),
        Some("--listen") => {
            let hwnd = args.get(2).and_then(|s| s.parse::<isize>().ok()).unwrap_or(0);
            let pid = args.get(3).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            TOKEN.store(args.get(4).and_then(|s| u64::from_str_radix(s, 16).ok()).unwrap_or(0), std::sync::atomic::Ordering::Relaxed);
            listen(HWND(hwnd as *mut _), pid)
        }
        _ => 2,
    };
    std::process::exit(code);
}

/// This process's package full name (None: no identity, the package isn't registered here).
fn package() -> Option<String> {
    unsafe {
        let mut len = 0u32;
        if GetCurrentPackageFullName(&mut len, None) != ERROR_INSUFFICIENT_BUFFER || len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize];
        if GetCurrentPackageFullName(&mut len, Some(PWSTR(buf.as_mut_ptr()))) != ERROR_SUCCESS {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]))
    }
}

fn access() -> Option<UserNotificationListenerAccessStatus> {
    package()?;
    UserNotificationListener::Current().and_then(|l| l.GetAccessStatus()).ok()
}

fn access_text(a: Option<UserNotificationListenerAccessStatus>) -> &'static str {
    match a {
        Some(UserNotificationListenerAccessStatus::Allowed) => "allowed",
        Some(UserNotificationListenerAccessStatus::Denied) => "denied",
        Some(UserNotificationListenerAccessStatus::Unspecified) => "unspecified",
        Some(_) => "unknown",
        None => "unavailable",
    }
}

/// Wait for a WinRT operation without polling: its Completed handler wakes us (at most `ms`).
fn wait<T: RuntimeType + 'static>(op: IAsyncOperation<T>, ms: u64) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    op.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, status| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(status);
        }
        Ok(())
    }))
    .ok()?;
    match rx.recv_timeout(Duration::from_millis(ms)) {
        Ok(AsyncStatus::Completed) => op.GetResults().ok(),
        _ => {
            let _ = op.Cancel();
            None
        }
    }
}

/// Like `wait`, on a UI thread: messages keep flowing while the operation runs (its Completed
/// handler sets an event; nothing polls).
fn wait_pumping<T: RuntimeType + 'static>(op: IAsyncOperation<T>, ms: u32) -> Option<T> {
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    unsafe {
        let ev = CreateEventW(None, true, false, None).ok()?;
        let raw = ev.0 as isize;
        op.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            let _ = SetEvent(HANDLE(raw as *mut _));
            Ok(())
        }))
        .ok()?;
        let deadline = windows::Win32::System::SystemInformation::GetTickCount64() + ms as u64;
        let done = loop {
            let now = windows::Win32::System::SystemInformation::GetTickCount64();
            if now >= deadline {
                break false;
            }
            let r = MsgWaitForMultipleObjects(Some(&[ev]), false, (deadline - now) as u32, QS_ALLINPUT);
            if r.0 == 0 {
                break true;
            }
            if r == WAIT_TIMEOUT {
                break false;
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        };
        let _ = CloseHandle(ev);
        if done && op.Status().ok() == Some(AsyncStatus::Completed) {
            op.GetResults().ok()
        } else {
            let _ = op.Cancel();
            None
        }
    }
}

/// `--request-access`: Windows' consent prompt (once; later answers come from Settings >
/// Privacy & security > Notifications). Exit 0 = allowed.
fn request_access() -> i32 {
    if package().is_none() {
        println!("access=unavailable\nerror=no package identity (run aroot --identity install)");
        return 3;
    }
    let r = UserNotificationListener::Current().and_then(|l| l.RequestAccessAsync());
    // The prompt waits for the user: give them time (pumping messages meanwhile).
    let a = r.ok().and_then(|op| wait_pumping(op, 600_000));
    println!("access={}", access_text(a));
    if a == Some(UserNotificationListenerAccessStatus::Allowed) {
        0
    } else {
        4
    }
}

// ---------------------------------------------------------------- listening

/// The token Aroot gave on the command line (`toast_wire::seal`): in front of every message.
static TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Send one message to Aroot's toasts window (a second at most: Aroot never blocks us).
fn send(to: HWND, from: HWND, tag: usize, bytes: &[u8]) -> bool {
    let mut bytes = wire::seal(TOKEN.load(std::sync::atomic::Ordering::Relaxed), bytes);
    let cds = COPYDATASTRUCT { dwData: tag, cbData: bytes.len() as u32, lpData: bytes.as_mut_ptr() as *mut _ };
    let mut res = 0usize;
    unsafe { SendMessageTimeoutW(to, WM_COPYDATA, WPARAM(from.0 as usize), LPARAM(&cds as *const _ as isize), SMTO_ABORTIFHUNG | SMTO_BLOCK, 1000, Some(&mut res)).0 != 0 }
}

fn aroot_window() -> HWND {
    unsafe { FindWindowExW(Some(HWND_MESSAGE), None, &HSTRING::from(wire::AROOT_CLASS), None).unwrap_or_default() }
}

/// Where app logos are kept (`%APPDATA%\aroot\toast-icons`).
fn logo_dir() -> std::path::PathBuf {
    std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_default().join("aroot").join("toast-icons")
}

/// The app's logo as a PNG file, written once per app (Aroot reads it for the banner).
fn logo(aumid: &str, info: &windows::ApplicationModel::AppDisplayInfo) -> String {
    let path = logo_dir().join(wire::logo_file_name(aumid));
    if path.exists() {
        return path.to_string_lossy().into_owned();
    }
    let bytes = (|| -> Option<Vec<u8>> {
        let r = info.GetLogo(Size { Width: 64.0, Height: 64.0 }).ok()?;
        let s: IRandomAccessStreamWithContentType = wait(r.OpenReadAsync().ok()?, 3000)?;
        let n = s.Size().ok()? as u32;
        if n == 0 || n > 4 << 20 {
            return None;
        }
        let reader = DataReader::CreateDataReader(&s).ok()?;
        let got = wait(reader.LoadAsync(n).ok()?, 3000)?;
        let mut buf = vec![0u8; got as usize];
        reader.ReadBytes(&mut buf).ok()?;
        Some(buf)
    })();
    match bytes {
        Some(b) if std::fs::create_dir_all(logo_dir()).is_ok() && std::fs::write(&path, &b).is_ok() => path.to_string_lossy().into_owned(),
        _ => String::new(),
    }
}

/// A toast as Aroot shows it: the generic binding's first text line is the title, the others
/// the body.
fn read_toast(n: &UserNotification) -> Option<wire::Toast> {
    let id = n.Id().ok()?;
    let app = n.AppInfo().ok()?;
    let aumid = app.AppUserModelId().ok()?.to_string();
    let display = app.DisplayInfo().ok();
    let name = display.as_ref().and_then(|d| d.DisplayName().ok()).map(|s| s.to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| aumid.rsplit(['!', '.']).next().unwrap_or(&aumid).to_string());
    let mut lines = Vec::new();
    if let Ok(b) = n.Notification().and_then(|t| t.Visual()).and_then(|v| v.GetBinding(&KnownNotificationBindings::ToastGeneric()?)) {
        if let Ok(texts) = b.GetTextElements() {
            for t in texts {
                if let Ok(s) = t.Text() {
                    let s = s.to_string();
                    if !s.trim().is_empty() {
                        lines.push(s);
                    }
                }
            }
        }
    }
    let title = if lines.is_empty() { name.clone() } else { lines.remove(0) };
    let logo = display.as_ref().map(|d| logo(&aumid, d)).unwrap_or_default();
    Some(wire::Toast { id, aumid, app: name, title, body: lines.join("\n"), logo })
}

/// The helper's own window: Aroot asks it to remove toasts, or closes it.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COPYDATA => {
            let Some(cds) = (lp.0 as *const COPYDATASTRUCT).as_ref() else { return LRESULT(0) };
            if cds.dwData != wire::TAG_REMOVE || cds.lpData.is_null() || cds.cbData as usize > 8 + 11 * wire::IDS_MAX {
                return LRESULT(0);
            }
            // Only Aroot (the process that started us) may ask.
            let mut pid = 0u32;
            GetWindowThreadProcessId(HWND(wp.0 as *mut _), Some(&mut pid));
            if pid != PARENT.load(std::sync::atomic::Ordering::Relaxed) {
                return LRESULT(0);
            }
            let sealed = std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize);
            let Some(bytes) = wire::unseal(TOKEN.load(std::sync::atomic::Ordering::Relaxed), sealed) else { return LRESULT(0) };
            if let Ok(l) = UserNotificationListener::Current() {
                for id in wire::decode_ids(bytes) {
                    let _ = l.RemoveNotification(id);
                }
            }
            LRESULT(1)
        }
        // The package's background task: a toast came or went.
        wire::WM_HELPER_SYNC => {
            TRIES.store(0, Ordering::Relaxed);
            sync(true);
            LRESULT(0)
        }
        // Not everything reached Aroot: once more in a moment.
        WM_AGAIN => {
            SetTimer(Some(hwnd), 1, 2000, None);
            LRESULT(0)
        }
        WM_TIMER => {
            let _ = KillTimer(Some(hwnd), 1);
            sync(true);
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

static PARENT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// `pid` runs an `aroot.exe`, by the name in a Toolhelp snapshot (no handle is opened).
fn is_aroot(pid: u32) -> bool {
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    let mut found = false;
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut pe = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut pe).is_ok();
        while more {
            if pe.th32ProcessID == pid {
                let n = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(pe.szExeFile.len());
                found = String::from_utf16_lossy(&pe.szExeFile[..n]).eq_ignore_ascii_case("aroot.exe");
                break;
            }
            more = Process32NextW(snap, &mut pe).is_ok();
        }
        let _ = CloseHandle(snap);
    }
    pid != 0 && found
}

/// `--listen`: tell Aroot every toast until Aroot ends. Exit 3 = no identity, 4 = no access.
fn listen(aroot: HWND, parent: u32) -> i32 {
    PARENT.store(parent, std::sync::atomic::Ordering::Relaxed);
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = HSTRING::from(wire::HELPER_CLASS);
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: PCWSTR(class.as_ptr()), ..Default::default() };
        RegisterClassExW(&wc);
        let me = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(class.as_ptr()), w!("aroot.notify"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None).unwrap_or_default();
        let to = if aroot.is_invalid() { aroot_window() } else { aroot };
        let state = |s: &str| send(to, me, wire::TAG_STATE, s.as_bytes());
        if package().is_none() {
            state("no-identity");
            return 3;
        }
        let Ok(listener) = UserNotificationListener::Current() else {
            state("error: no listener");
            return 5;
        };
        let a = listener.GetAccessStatus().ok();
        if a != Some(UserNotificationListenerAccessStatus::Allowed) {
            state(&format!("access={}", access_text(a)));
            return 4;
        }
        // The background host runs below our integrity level: let its one message through
        // (nothing else; UIPI keeps blocking every other message from there).
        let _ = ChangeWindowMessageFilterEx(me, wire::WM_HELPER_SYNC, MSGFLT_ALLOW, None);
        TARGET.store(to.0 as isize, Ordering::Relaxed);
        ME.store(me.0 as isize, Ordering::Relaxed);
        // What is in Windows' center now is old news: only what comes after is shown.
        let seen = sync(false);
        // Windows wakes us for every toast through the package's background task
        // (aroot_bgtask.dll posts WM_HELPER_SYNC): the listener's own NotificationChanged event
        // is not delivered to desktop processes (tested on 26300).
        let task = register_task();
        // Kept as well: where Windows does deliver it, it costs nothing extra (same sync).
        let handler = TypedEventHandler::<UserNotificationListener, UserNotificationChangedEventArgs>::new(|_, _| {
            TRIES.store(0, Ordering::Relaxed);
            sync(true);
            Ok(())
        });
        let token = listener.NotificationChanged(&handler).ok();
        state(&format!("listening ({} toast(s) in Windows' center; background task {task})", seen.map(|n| n.to_string()).unwrap_or_else(|| "?".into())));
        // Only an aroot.exe is waited on (its name from a Toolhelp snapshot first, no handle).
        let parent_h = if is_aroot(parent) { OpenProcess(PROCESS_SYNCHRONIZE, false, parent).ok() } else { None };
        let handles: Vec<HANDLE> = parent_h.into_iter().collect();
        'run: loop {
            let r = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
            if !handles.is_empty() && r.0 == 0 {
                break; // Aroot ended
            }
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'run;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if let Some(t) = token {
            let _ = listener.RemoveNotificationChanged(t);
        }
        // Aroot is gone: Windows should not start us for every toast meanwhile.
        unregister_task();
        for h in handles {
            let _ = CloseHandle(h);
        }
        let _ = DestroyWindow(me);
        0
    }
}


// ---------------------------------------------------------------- background task

/// Aroot's toasts window and ours (`--listen`), for the background task's sync.
static TARGET: AtomicIsize = AtomicIsize::new(0);
static ME: AtomicIsize = AtomicIsize::new(0);
/// Toast ids already told to Aroot (or there before we started).
static KNOWN: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
/// To our own window: `sync` again soon (`sync_later`).
const WM_AGAIN: u32 = WM_APP + 1;
/// How often `sync` was tried again since Windows last woke us.
static TRIES: AtomicU32 = AtomicU32::new(0);
const TRIES_MAX: u32 = 5;

/// Aroot was too busy to listen, or Windows' list couldn't be read: again in 2 s, a few times.
/// (After that the next toast brings what is missing too.)
fn sync_later() {
    if TRIES.fetch_add(1, Ordering::Relaxed) < TRIES_MAX {
        unsafe {
            let _ = PostMessageW(Some(HWND(ME.load(Ordering::Relaxed) as *mut _)), WM_AGAIN, WPARAM(0), LPARAM(0));
        }
    }
}

/// Windows' list can't be read. Access was taken away: say so and end (Aroot then gives Windows'
/// own banners back).
fn list_failed() {
    let a = access();
    if a == Some(UserNotificationListenerAccessStatus::Allowed) {
        return sync_later();
    }
    let (to, me) = (HWND(TARGET.load(Ordering::Relaxed) as *mut _), HWND(ME.load(Ordering::Relaxed) as *mut _));
    send(to, me, wire::TAG_STATE, format!("access={}", access_text(a)).as_bytes());
    unsafe {
        let _ = PostMessageW(Some(me), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Compare Windows' center with what Aroot was told: new toasts go to Aroot (`tell`), gone
/// ones are reported removed; what didn't reach Aroot is told next time. Returns how many toasts
/// are in the center. Runs on a toast (the background task or the event), and a few times more
/// when that failed (`sync_later`).
fn sync(tell: bool) -> Option<u32> {
    let list = UserNotificationListener::Current().and_then(|l| l.GetNotificationsAsync(NotificationKinds::Toast)).ok().and_then(|op| wait(op, 3000));
    let Some(list) = list else {
        if tell {
            list_failed();
        }
        return None;
    };
    let n = list.Size().ok()?;
    let mut guard = KNOWN.lock().ok()?;
    let known = guard.get_or_insert_with(HashSet::new);
    let (to, me) = (HWND(TARGET.load(Ordering::Relaxed) as *mut _), HWND(ME.load(Ordering::Relaxed) as *mut _));
    let mut now = HashSet::new();
    let mut late = Vec::new();
    for i in 0..n {
        let Ok(t) = list.GetAt(i) else { continue };
        let Ok(id) = t.Id() else { continue };
        now.insert(id);
        if known.contains(&id) || !tell {
            continue;
        }
        match read_toast(&t) {
            Some(x) => {
                if !send(to, me, wire::TAG_ADDED, &wire::encode_toast(&x)) {
                    late.push(id);
                }
            }
            // Logged (no content) so a toast that never shows can be told from one never seen.
            None => {
                send(to, me, wire::TAG_STATE, format!("toast {id} added but unreadable").as_bytes());
            }
        }
    }
    if tell {
        let fresh = now.difference(known).count();
        let gone: Vec<u32> = known.difference(&now).copied().collect();
        send(to, me, wire::TAG_STATE, format!("toast sync: {fresh} new, {} gone", gone.len()).as_bytes());
        let unsaid: Vec<u32> = gone.into_iter().filter(|id| !send(to, me, wire::TAG_REMOVED, &wire::encode_id(*id))).collect();
        if !(late.is_empty() && unsaid.is_empty()) {
            sync_later();
        }
        // Aroot doesn't know of these yet.
        now.retain(|id| !late.contains(id));
        now.extend(unsaid);
    }
    *known = now;
    Some(n)
}

/// Our registrations (normally at most one).
fn our_tasks() -> Vec<windows::ApplicationModel::Background::IBackgroundTaskRegistration> {
    let mut v = Vec::new();
    let Ok(all) = BackgroundTaskRegistration::AllTasks() else { return v };
    let Ok(it) = all.First() else { return v };
    while it.HasCurrent().unwrap_or(false) {
        if let Ok(r) = it.Current().and_then(|kv| kv.Value()) {
            if r.Name().map(|n| n == wire::TASK_NAME).unwrap_or(false) {
                v.push(r);
            }
        }
        if !it.MoveNext().unwrap_or(false) {
            break;
        }
    }
    v
}

/// Our own registration (`register_task`).
static TASK_ID: Mutex<Option<GUID>> = Mutex::new(None);

/// Register "start the helper's task on every toast", in place of earlier registrations: the
/// helper that made them takes them away when it ends. A short word for the log.
fn register_task() -> String {
    let old = our_tasks();
    let r = (|| -> Result<GUID> {
        let b = BackgroundTaskBuilder::new()?;
        b.SetName(&HSTRING::from(wire::TASK_NAME))?;
        b.SetTaskEntryPoint(&HSTRING::from(wire::TASK_CLASS))?;
        b.SetTrigger(&UserNotificationChangedTrigger::Create(NotificationKinds::Toast)?)?;
        b.Register()?.TaskId()
    })();
    match r {
        Ok(id) => {
            *TASK_ID.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
            for t in old {
                // (Windows may have handed out the old one again.)
                if t.TaskId().is_ok_and(|t| t != id) {
                    let _ = t.Unregister(true);
                }
            }
            "registered".into()
        }
        Err(_) if !old.is_empty() => "kept".into(),
        Err(e) => format!("failed ({:#010x} {})", e.code().0, e.message()),
    }
}

/// Take our registration away, not that of a helper started since.
fn unregister_task() {
    let own = *TASK_ID.lock().unwrap_or_else(|e| e.into_inner());
    for r in our_tasks() {
        if own.is_none() || r.TaskId().ok() == own {
            let _ = r.Unregister(true);
        }
    }
}

/// `--bg-probe <file>`: which background triggers Windows accepts for this package (each one
/// registered and taken away at once). A diagnostic, written to `<file>`.
fn bg_probe(out: &str) -> i32 {
    use windows::ApplicationModel::Background::{IBackgroundTrigger, SystemTrigger, SystemTriggerType, TimeTrigger};
    let mut lines = vec![format!("identity={}", package().unwrap_or_else(|| "none".into()))];
    let tries: Vec<(&str, Result<IBackgroundTrigger>)> = vec![
        ("UserNotificationChanged(Toast)", UserNotificationChangedTrigger::Create(NotificationKinds::Toast).and_then(|t| t.cast())),
        ("Time(15 min)", TimeTrigger::Create(15, false).and_then(|t| t.cast())),
        ("System(TimeZoneChange)", SystemTrigger::Create(SystemTriggerType::TimeZoneChange, false).and_then(|t| t.cast())),
    ];
    for (name, trig) in tries {
        let r = (|| -> Result<()> {
            let b = BackgroundTaskBuilder::new()?;
            b.SetName(&HSTRING::from("Aroot probe"))?;
            b.SetTaskEntryPoint(&HSTRING::from(wire::TASK_CLASS))?;
            b.SetTrigger(&trig?)?;
            let reg = b.Register()?;
            reg.Unregister(true)?;
            Ok(())
        })();
        lines.push(format!("{name}: {}", match r { Ok(()) => "ok".to_string(), Err(e) => format!("{:#010x} {}", e.code().0, e.message()) }));
    }
    let access = windows::ApplicationModel::Background::BackgroundExecutionManager::GetAccessStatus().map(|a| a.0.to_string()).unwrap_or_else(|e| format!("{e}"));
    lines.push(format!("background access status={access}"));
    let _ = std::fs::write(out, lines.join("\n"));
    0
}
