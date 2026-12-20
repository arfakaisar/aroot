//! Which apps use the camera, the microphone or the location right now, for the menu bar's
//! privacy indicator (the Windows taskbar that normally shows it is hidden).
//!
//! Event-driven, on one thread that sleeps on three events while the bar shows; game mode, full
//! screen and quitting end it. No process handle is opened and no device is touched:
//!
//!  - camera: Media Foundation's sensor activity monitor (reports when a stream starts or stops);
//!  - microphone: Core Audio's capture sessions (a session is active while its stream runs);
//!  - location: `LastUsedTimeStop == 0` in the consent store, with `RegNotifyChangeKeyValue`.
//!
//! The consent store also has the camera and the microphone, but recent Windows 11 builds
//! stopped writing the times there (seen on 26300: no entry has any), so it only serves the
//! location, which has no other public source. On those builds the arrow stays away.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::{GetSystemTimeAsFileTime, GetTickCount64};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, log};

/// Posted to the window given to `watch` when `usage` changed.
pub const WM_APP_INUSE: u32 = WM_APP + 211;

/// Who uses what right now.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Usage {
    /// Process ids with a camera / microphone stream running.
    pub camera: Vec<u32>,
    pub mic: Vec<u32>,
    /// Apps in the consent store: a program file, or a package family name.
    pub location: Vec<String>,
}

impl Usage {
    /// What the bar shows: (camera, microphone, location).
    pub fn kinds(&self) -> (bool, bool, bool) {
        (!self.camera.is_empty(), !self.mic.is_empty(), !self.location.is_empty())
    }

    /// Something `before` showed is no longer in use.
    fn ends(&self, before: &Usage) -> bool {
        let (a, b) = (self.kinds(), before.kinds());
        (b.0 && !a.0) || (b.1 && !a.1) || (b.2 && !a.2)
    }
}

/// The indicator stays this long after the last use: an app that opens a device for a moment is
/// still seen, and one that opens it again at once doesn't make the bar jump.
const LINGER: Duration = Duration::from_millis(1000);

static USAGE: Mutex<Usage> = Mutex::new(Usage { camera: Vec::new(), mic: Vec::new(), location: Vec::new() });
/// Camera streams by device, from the monitor's reports.
static CAMERAS: Mutex<Vec<(String, Vec<u32>)>> = Mutex::new(Vec::new());
/// An audio device came, went or changed state: the capture devices are opened again.
static DEVICES: AtomicBool = AtomicBool::new(false);

/// The running watch: its stop and wake events.
static WATCH: Mutex<Option<(isize, isize)>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Who uses what, as last seen.
pub fn usage() -> Usage {
    lock(&USAGE).clone()
}

/// A callback saw a change: the thread looks again (any thread).
fn wake() {
    if let Some((_, w)) = *lock(&WATCH) {
        unsafe {
            let _ = SetEvent(HANDLE(w as *mut _));
        }
    }
}

/// Follow the use of the devices (`on`) and tell `to` with `WM_APP_INUSE`, or stop. Cheap to
/// call again.
pub fn watch(on: bool, to: HWND) {
    let mut g = lock(&WATCH);
    if !on {
        // The thread sees it and closes the events itself.
        if let Some((stop, _)) = g.take() {
            unsafe {
                let _ = SetEvent(HANDLE(stop as *mut _));
            }
        }
        return;
    }
    if g.is_some() {
        return;
    }
    let (Ok(stop), Ok(wake)) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }, unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else { return };
    let (stop, wake, to) = (stop.0 as isize, wake.0 as isize, to.0 as isize);
    *g = Some((stop, wake));
    drop(g);
    let job = move || {
        super::controls::keep_mta();
        run(HANDLE(stop as *mut _), HANDLE(wake as *mut _), HWND(to as *mut _));
        end(stop, wake);
    };
    if std::thread::Builder::new().name("aroot-inuse".into()).spawn(job).is_err() {
        end(stop, wake);
    }
}

/// The watch `stop` belongs to is over: forget it (unless a newer one took its place) and close
/// its events. Under the lock, so no callback signals a closed handle.
fn end(stop: isize, wake: isize) {
    let mut g = lock(&WATCH);
    if g.is_some_and(|w| w.0 == stop) {
        *g = None;
    }
    unsafe {
        let _ = CloseHandle(HANDLE(stop as *mut _));
        let _ = CloseHandle(HANDLE(wake as *mut _));
    }
}

fn run(stop: HANDLE, wake: HANDLE, to: HWND) {
    let Ok(reg) = (unsafe { CreateEventW(None, false, false, PCWSTR::null()) }) else { return };
    let location = LocationKey::open();
    if let Some(k) = &location {
        k.arm(reg);
    }
    let camera = CameraMonitor::start();
    let mut mics = Mics::open();
    // Something stopped being used: since when (see LINGER).
    let mut ending: Option<Instant> = None;
    // Always told once: the bar may be a new one, or missed the last change behind a game.
    let mut first = true;
    loop {
        if DEVICES.swap(false, Ordering::Relaxed) {
            if let Some(m) = &mut mics {
                m.reopen();
            }
        }
        let now = Usage {
            camera: camera_pids(&lock(&CAMERAS)),
            mic: mics.as_mut().map(|m| m.active()).unwrap_or_default(),
            location: location.as_ref().map(|k| k.users()).unwrap_or_default(),
        };
        let shown = usage();
        let mut wait = INFINITE;
        if now.ends(&shown) && ending.is_none_or(|t| t.elapsed() < LINGER) {
            let left = LINGER.saturating_sub(ending.get_or_insert_with(Instant::now).elapsed());
            wait = left.as_millis() as u32 + 1;
        } else {
            ending = None;
            if now != shown || std::mem::take(&mut first) {
                *lock(&USAGE) = now;
                unsafe {
                    let _ = PostMessageW(Some(to), WM_APP_INUSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        let woke = unsafe { WaitForMultipleObjects(&[stop, wake, reg], false, wait) };
        if woke.0 == 2 {
            // One shot: asked again before the values are read, so no change is missed.
            if let Some(k) = &location {
                k.arm(reg);
            }
        } else if woke.0 != 1 && woke != WAIT_TIMEOUT {
            break;
        }
    }
    drop(mics);
    drop(camera);
    // The key first: closing it signals its event.
    drop(location);
    unsafe {
        let _ = CloseHandle(reg);
    }
}

// ---------------------------------------------------------------- camera

fn camera_pids(cams: &[(String, Vec<u32>)]) -> Vec<u32> {
    let mut v: Vec<u32> = cams.iter().flat_map(|(_, p)| p.iter().copied()).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Take a report in: the devices it names have these users now, the others keep theirs.
fn camera_report(cams: &mut Vec<(String, Vec<u32>)>, device: String, pids: Vec<u32>) {
    cams.retain(|(d, _)| *d != device);
    if !pids.is_empty() {
        cams.push((device, pids));
    }
}

#[implement(IMFSensorActivitiesReportCallback)]
struct CameraCb {
    _p: (),
}

impl IMFSensorActivitiesReportCallback_Impl for CameraCb_Impl {
    fn OnActivitiesReport(&self, report: Ref<IMFSensorActivitiesReport>) -> Result<()> {
        let Some(r) = report.as_ref() else { return Ok(()) };
        unsafe {
            for i in 0..r.GetCount()?.min(64) {
                let dev = r.GetActivityReport(i)?;
                let (mut name, mut n) = ([0u16; 1024], 0u32);
                if dev.GetSymbolicLink(&mut name, &mut n).is_err() {
                    let _ = dev.GetFriendlyName(&mut name, &mut n);
                }
                let mut pids = Vec::new();
                for k in 0..dev.GetProcessCount()?.min(64) {
                    let p = dev.GetProcessActivity(k)?;
                    if p.GetStreamingState()?.as_bool() {
                        pids.push(p.GetProcessId()?);
                    }
                }
                camera_report(&mut lock(&CAMERAS), from_wide(&name), pids);
            }
        }
        wake();
        Ok(())
    }
}

/// Media Foundation, started for as long as this lives (the monitor answers MF_E_SHUTDOWN
/// without it). "Lite": no network part.
struct Mf(unsafe extern "system" fn() -> HRESULT);

impl Mf {
    fn start() -> Option<Mf> {
        type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
        type Shutdown = unsafe extern "system" fn() -> HRESULT;
        unsafe {
            let lib = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let startup: Startup = std::mem::transmute(GetProcAddress(lib, s!("MFStartup"))?);
            let shutdown: Shutdown = std::mem::transmute(GetProcAddress(lib, s!("MFShutdown"))?);
            startup(MF_VERSION, MFSTARTUP_LITE).is_ok().then_some(Mf(shutdown))
        }
    }
}

impl Drop for Mf {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.0)();
        }
    }
}

/// The running monitor; released before Media Foundation (field order).
struct CameraMonitor {
    monitor: IMFSensorActivityMonitor,
    _mf: Mf,
}

impl CameraMonitor {
    /// The libraries are looked up at run time: Windows N comes without Media Foundation, and
    /// Aroot must start there too.
    fn start() -> Option<CameraMonitor> {
        type Create = unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT;
        lock(&CAMERAS).clear();
        let mf = Mf::start()?;
        unsafe {
            let lib = LoadLibraryExW(w!("mfsensorgroup.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let create: Create = std::mem::transmute(GetProcAddress(lib, s!("MFCreateSensorActivityMonitor"))?);
            let cb: IMFSensorActivitiesReportCallback = CameraCb { _p: () }.into();
            let mut out = std::ptr::null_mut();
            let r = create(cb.as_raw(), &mut out);
            if r.is_err() || out.is_null() {
                log(&format!("privacy indicator: no camera monitor ({r:?})"));
                return None;
            }
            let monitor = IMFSensorActivityMonitor::from_raw(out);
            if let Err(e) = monitor.Start() {
                log(&format!("privacy indicator: camera monitor: {e}"));
                return None;
            }
            Some(CameraMonitor { monitor, _mf: mf })
        }
    }
}

impl Drop for CameraMonitor {
    fn drop(&mut self) {
        unsafe {
            let _ = self.monitor.Stop();
        }
    }
}

// ---------------------------------------------------------------- microphone

#[implement(IAudioSessionEvents)]
struct SessionCb {
    _p: (),
}

impl IAudioSessionEvents_Impl for SessionCb_Impl {
    fn OnDisplayNameChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnIconPathChanged(&self, _: &PCWSTR, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, _: AudioSessionState) -> Result<()> {
        wake();
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        wake();
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct NewSessionCb {
    _p: (),
}

impl IAudioSessionNotification_Impl for NewSessionCb_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> Result<()> {
        wake();
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DevicesCb {
    _p: (),
}

fn devices_changed() -> Result<()> {
    DEVICES.store(true, Ordering::Relaxed);
    wake();
    Ok(())
}

impl IMMNotificationClient_Impl for DevicesCb_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> Result<()> {
        devices_changed()
    }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> Result<()> {
        devices_changed()
    }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> Result<()> {
        devices_changed()
    }
    fn OnDefaultDeviceChanged(&self, _: EDataFlow, _: ERole, _: &PCWSTR) -> Result<()> {
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// The capture devices with their sessions, each session with our listener on it.
struct Mics {
    en: IMMDeviceEnumerator,
    devices: IMMNotificationClient,
    created: IAudioSessionNotification,
    managers: Vec<IAudioSessionManager2>,
    /// By session instance.
    sessions: HashMap<String, (IAudioSessionControl2, IAudioSessionEvents)>,
}

impl Mics {
    fn open() -> Option<Mics> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok()?;
            let devices: IMMNotificationClient = DevicesCb { _p: () }.into();
            let _ = en.RegisterEndpointNotificationCallback(&devices);
            let mut m = Mics { en, devices, created: NewSessionCb { _p: () }.into(), managers: Vec::new(), sessions: HashMap::new() };
            m.reopen();
            Some(m)
        }
    }

    fn close(&mut self) {
        unsafe {
            for (_, (s, cb)) in self.sessions.drain() {
                let _ = s.UnregisterAudioSessionNotification(&cb);
            }
            for m in self.managers.drain(..) {
                let _ = m.UnregisterSessionNotification(&self.created);
            }
        }
    }

    /// Open every microphone there is now (its sessions only, never its stream).
    fn reopen(&mut self) {
        self.close();
        unsafe {
            let Ok(list) = self.en.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) else { return };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(m) = list.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_INPROC_SERVER, None)) else { continue };
                let _ = m.RegisterSessionNotification(&self.created);
                self.managers.push(m);
            }
        }
    }

    /// The processes recording now; listeners go onto new sessions and off the ones gone.
    /// (Asking for the list is also what makes Windows report new sessions.)
    fn active(&mut self) -> Vec<u32> {
        let mut pids = Vec::new();
        let mut seen = HashMap::new();
        for m in &self.managers {
            let Ok(list) = (unsafe { m.GetSessionEnumerator() }) else { continue };
            for i in 0..unsafe { list.GetCount() }.unwrap_or(0) {
                let Ok(s) = (unsafe { list.GetSession(i) }).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                let id = unsafe {
                    let Ok(p) = s.GetSessionInstanceIdentifier() else { continue };
                    let id = p.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(p.0 as *const _));
                    id
                };
                // The listener before the state: a change in between wakes us again.
                let entry = self.sessions.remove(&id).or_else(|| {
                    let cb: IAudioSessionEvents = SessionCb { _p: () }.into();
                    unsafe { s.RegisterAudioSessionNotification(&cb) }.ok().map(|_| (s.clone(), cb))
                });
                if let Some(e) = entry {
                    seen.insert(id, e);
                }
                // (With several processes in one session: the first, which can be named.)
                let pid = unsafe { s.GetProcessId() }.unwrap_or(0);
                if unsafe { s.GetState() } == Ok(AudioSessionStateActive) && pid != 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        for (_, (s, cb)) in std::mem::replace(&mut self.sessions, seen) {
            unsafe {
                let _ = s.UnregisterAudioSessionNotification(&cb);
            }
        }
        pids.sort_unstable();
        pids
    }
}

impl Drop for Mics {
    fn drop(&mut self) {
        self.close();
        unsafe {
            let _ = self.en.UnregisterEndpointNotificationCallback(&self.devices);
        }
    }
}

// ---------------------------------------------------------------- location

/// The user's consent store for the location: one key per app, packaged apps by family name,
/// the others under `NonPackaged` by path with `#` for `\`.
struct LocationKey(HKEY);

impl LocationKey {
    fn open() -> Option<LocationKey> {
        let mut key = HKEY::default();
        let path = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\location");
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path, None, KEY_READ, &mut key) };
        (r == ERROR_SUCCESS).then_some(LocationKey(key))
    }

    /// Signal `ev` once at the next change below the key.
    fn arm(&self, ev: HANDLE) {
        unsafe {
            let _ = RegNotifyChangeKeyValue(self.0, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(ev), true);
        }
    }

    fn users(&self) -> Vec<String> {
        let mut found = Vec::new();
        for name in subkeys(self.0, PCWSTR::null()) {
            if name.eq_ignore_ascii_case("NonPackaged") {
                for app in subkeys(self.0, w!("NonPackaged")) {
                    if in_use(self.0, &format!("NonPackaged\\{app}")) {
                        found.push(app.replace('#', "\\"));
                    }
                }
            } else if in_use(self.0, &name) {
                found.push(name);
            }
        }
        if found.is_empty() {
            return found;
        }
        // Aroot's own Wi-Fi panel reads the networks around, which counts as a location use. A
        // program that isn't running can't use anything (it crashed, its entry was left open).
        let me = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
        let mut running = Vec::new();
        crate::system::sysinfo::each_process(|_, _, exe| running.push(exe.to_lowercase()));
        found.retain(|f| keep_user(f, &me, &running));
        found
    }
}

impl Drop for LocationKey {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn keep_user(user: &str, me: &str, running: &[String]) -> bool {
    let Some((_, exe)) = user.rsplit_once('\\') else { return true };
    let exe = exe.to_lowercase();
    user.to_lowercase() != me && running.contains(&exe)
}

fn subkeys(root: HKEY, sub: PCWSTR) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(root, sub, None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return out;
        }
        let mut name = [0u16; 512];
        for i in 0..2000u32 {
            let mut n = name.len() as u32;
            if RegEnumKeyExW(key, i, Some(PWSTR(name.as_mut_ptr())), &mut n, None, None, None, None) != ERROR_SUCCESS {
                break;
            }
            out.push(String::from_utf16_lossy(&name[..n as usize]));
        }
        let _ = RegCloseKey(key);
    }
    out
}

fn in_use(root: HKEY, sub: &str) -> bool {
    let sub = HSTRING::from(sub);
    let time = |name: PCWSTR| -> Option<u64> {
        let (mut v, mut n) = (0u64, 8u32);
        let r = unsafe { RegGetValueW(root, &sub, name, RRF_RT_REG_QWORD, None, Some(&mut v as *mut u64 as *mut _), Some(&mut n)) };
        (r == ERROR_SUCCESS).then_some(v)
    };
    open_since(time(w!("LastUsedTimeStart")), time(w!("LastUsedTimeStop")), booted())
}

/// A use that began and has no end. One from before Windows started was cut off by a power loss.
fn open_since(start: Option<u64>, stop: Option<u64>, booted: u64) -> bool {
    start.is_some_and(|s| s > booted) && stop == Some(0)
}

/// When Windows started, as a FILETIME.
fn booted() -> u64 {
    let now = unsafe { GetSystemTimeAsFileTime() };
    let now = ((now.dwHighDateTime as u64) << 32) | now.dwLowDateTime as u64;
    now.saturating_sub(unsafe { GetTickCount64() } * 10_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_uses() {
        assert!(open_since(Some(200), Some(0), 100));
        assert!(!open_since(Some(200), Some(300), 100), "ended");
        assert!(!open_since(Some(50), Some(0), 100), "left open before the last start");
        assert!(!open_since(None, None, 100), "never used (or a build that keeps no times)");
        assert!(!open_since(Some(200), None, 100));
    }

    #[test]
    fn location_users() {
        let run = vec!["maps.exe".to_string(), "aroot.exe".to_string()];
        let me = "c:\\apps\\aroot\\aroot.exe";
        assert!(keep_user("C:\\Tools\\Maps.exe", me, &run));
        assert!(!keep_user("C:\\Tools\\Gone.exe", me, &run));
        assert!(!keep_user("C:\\Apps\\Aroot\\aroot.exe", me, &run));
        assert!(keep_user("Microsoft.WindowsMaps_8wekyb3d8bbwe", me, &run));
    }

    #[test]
    fn camera_reports_replace_only_their_device() {
        let mut c = Vec::new();
        camera_report(&mut c, "a".into(), vec![7, 9]);
        camera_report(&mut c, "b".into(), vec![9]);
        assert_eq!(camera_pids(&c), vec![7, 9]);
        camera_report(&mut c, "a".into(), vec![]);
        assert_eq!(camera_pids(&c), vec![9]);
        camera_report(&mut c, "b".into(), vec![]);
        assert!(c.is_empty());
    }

    /// Starts and stops the real watch (it opens no device): `--ignored`, as it needs this PC's
    /// audio and camera services.
    #[test]
    #[ignore]
    fn watch_starts_and_stops() {
        unsafe {
            let h = CreateWindowExW(Default::default(), w!("STATIC"), None, Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap();
            super::super::controls::keep_mta();
            let t = Instant::now();
            let cam = CameraMonitor::start();
            println!("camera monitor: {}; {:?}", cam.is_some(), t.elapsed());
            drop(cam);
            println!("stopped: {:?}", t.elapsed());
            let mut m = Mics::open().expect("audio service");
            println!("recording now: {:?}; {} microphones, {} sessions; {:?}", m.active(), m.managers.len(), m.sessions.len(), t.elapsed());
            drop(m);
            watch(true, h);
            let mut msg = MSG::default();
            assert!(GetMessageW(&mut msg, Some(h), WM_APP_INUSE, WM_APP_INUSE).0 > 0);
            println!("first report: {:?}", usage());
            let (stop, _) = lock(&WATCH).expect("running");
            let mut mine = HANDLE::default();
            DuplicateHandle(GetCurrentProcess(), HANDLE(stop as *mut _), GetCurrentProcess(), &mut mine, 0, false, DUPLICATE_SAME_ACCESS).unwrap();
            watch(false, h);
            assert_eq!(WaitForSingleObject(mine, 2000), WAIT_OBJECT_0);
            assert!(lock(&WATCH).is_none());
            let _ = CloseHandle(mine);
            let _ = DestroyWindow(h);
        }
    }

    #[test]
    fn an_end_is_noticed_per_kind() {
        let both = Usage { camera: vec![1], mic: vec![1], location: vec![] };
        let mic = Usage { mic: vec![1, 2], ..Usage::default() };
        assert!(mic.ends(&both) && !both.ends(&mic));
        assert!(!mic.ends(&Usage { mic: vec![3], ..Usage::default() }), "another app took over");
    }
}
