//! System controls for the Wi-Fi / Battery / Control Center panels.
//! All official Windows APIs (WLAN API, Core Audio, WMI, Windows.Devices.Radios,
//! Windows.Media.Control), used ONLY while a panel is open / the user interacts (no polling).
//!
//! Threading: anything that can take more than a few ms (radios, WLAN queries, WMI, media
//! sessions, power-mode writes) runs on small worker threads (MTA). They start lazily on first
//! use and then sleep on a channel (0 CPU when idle); one that holds nothing live exits after
//! [`IDLE_EXIT`] and starts again with the next job. Results come back as [`Res`] values: they
//! are queued here and announced to the panel window with a single `WM_APP_PANEL_ASYNC`.
//! Change notifications (WLAN, Bluetooth radio, audio endpoint, media session, power mode) are
//! only registered while a panel that shows them is open.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::core::*;
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    CurrentSessionChangedEventArgs, GlobalSystemMediaTransportControlsSession as MediaSession,
    GlobalSystemMediaTransportControlsSessionManager as MediaManager, GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
    MediaPropertiesChangedEventArgs, PlaybackInfoChangedEventArgs,
};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Power::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::{CloseThreadpoolTimer, CreateThreadpoolTimer, SetThreadpoolTimer, PTP_CALLBACK_INSTANCE, PTP_TIMER};
use windows::Win32::System::Variant::*;
use windows::Win32::System::Wmi::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, log, wide};

// ---------------------------------------------------------------- async results

/// Posted to the panel window when results are waiting in the queue (see [`take_results`]).
pub const WM_APP_PANEL_ASYNC: u32 = WM_APP + 20;

/// Result of a radio switch request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RadioResult {
    Ok,
    /// Windows refused (privacy setting / policy): the user has to use Settings.
    Denied,
    NoDevice,
    Failed,
    /// Windows didn't list the radios in time: state unknown, nothing was changed.
    TimedOut,
}

/// Something a worker / system callback found out. Drained by the panel on the UI thread.
pub enum Res {
    /// Full Wi-Fi status (radio, list, scanning).
    Wifi(WifiState),
    /// Outcome of a connection attempt (any connection that completed, matched by SSID).
    WifiConnect { ssid: String, ok: bool },
    /// Joining / forgetting networks, Auto-Join, connection details (`wlan.rs`).
    Wlan(super::wlan::WlanRes),
    /// Current radio state (`None` = no such radio).
    Radio { wifi: bool, state: Option<bool> },
    /// Result of `radio_set`.
    RadioSet { wifi: bool, on: bool, result: RadioResult },
    /// Display brightness 0..1 (`None` = not supported / failed).
    Bright(Option<f32>),
    /// Display mode, HDR and wireless displays (see `display`).
    Display(super::display::Msg),
    /// Endpoint volume changed outside aroot (keyboard, other app): (level, muted).
    Volume(f32, bool),
    /// The default playback device changed (headphones plugged in, BT headset...).
    AudioDevice,
    /// Now Playing (`None` = nothing is playing / no media session).
    Media(Option<MediaInfo>),
    /// Power mode (see [`power_mode`]).
    PowerMode(Option<Option<usize>>),
    /// Paired Bluetooth devices (`None` = Windows couldn't list them).
    BtDevices(Option<Vec<super::devices::BtDev>>),
    /// A connect / disconnect request for a Bluetooth audio device was sent (`ok`) or not.
    BtOp { id: String, ok: bool },
    /// Nearby devices, pairing and forgetting (see `btpair`).
    Bt(super::btpair::Event),
    /// Active audio outputs.
    Outputs(Vec<super::devices::AudioOut>),
    /// Result of switching the default output.
    OutputSet { id: String, ok: bool },
    /// An audio endpoint appeared, went away or changed state (re-read the outputs).
    AudioList,
    /// Mobile Hotspot state.
    Hotspot(super::devices::Hotspot),
    /// Mobile Hotspot state after a switch.
    HotspotSet(super::devices::Hotspot),
    /// Focus on/off (`None` = not supported).
    Focus(Option<bool>),
    /// Focus state after a switch.
    FocusSet(Option<bool>),
}

static TARGET: AtomicIsize = AtomicIsize::new(0);
static RESULTS: Mutex<Vec<Res>> = Mutex::new(Vec::new());
/// A `WM_APP_PANEL_ASYNC` is on its way (cleared by [`take_results`]).
static NOTIFIED: AtomicBool = AtomicBool::new(false);

/// The window that receives `WM_APP_PANEL_ASYNC` (the panel's foreground window).
pub fn set_target(hwnd: HWND) {
    TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
}

pub(crate) fn post(r: Res) {
    let notify = {
        let mut q = RESULTS.lock().unwrap_or_else(|e| e.into_inner());
        q.push(r);
        !NOTIFIED.swap(true, Ordering::AcqRel)
    };
    // One message per batch: the panel drains the whole queue.
    if notify {
        let target = HWND(TARGET.load(Ordering::Relaxed) as *mut _);
        // A null target would post to this (worker) thread, where nobody reads it.
        let sent = !target.is_invalid() && unsafe { PostMessageW(Some(target), WM_APP_PANEL_ASYNC, WPARAM(0), LPARAM(0)) }.is_ok();
        if !sent {
            // No message is coming (window gone, queue full): the next result tries again,
            // instead of every later one thinking the panel was already told.
            NOTIFIED.store(false, Ordering::Release);
        }
    }
}

pub fn take_results() -> Vec<Res> {
    // Cleared first: a result posted while we drain sends a new message (at worst an empty drain).
    NOTIFIED.store(false, Ordering::Release);
    std::mem::take(&mut *RESULTS.lock().unwrap_or_else(|e| e.into_inner()))
}

// ---------------------------------------------------------------- workers

type Job = Box<dyn FnOnce() + Send>;

/// A worker that holds nothing live exits after this long without a job.
pub(crate) const IDLE_EXIT: Duration = Duration::from_secs(30);

/// A lazily started worker thread (MTA) that runs jobs in order and sleeps when idle. It exits
/// after [`IDLE_EXIT`] without a job unless `busy` says it holds something later jobs need, and
/// starts again (transparently) with the next job.
pub(crate) struct Worker {
    name: &'static str,
    /// The running thread's queue, with that thread's number.
    tx: Mutex<Option<(u32, Sender<Job>)>>,
    /// Asked on the worker thread: it owns something live in its thread-locals (a watcher, a
    /// subscription, a join being watched), so it must not exit.
    busy: fn() -> bool,
    /// Run on the worker thread before it exits: drop its COM objects while COM is still set up.
    release: fn(),
}

fn never() -> bool {
    false
}

fn nothing() {}

/// The process MTA stays up while no worker runs: COM objects that outlive a worker (WinRT
/// operations in flight, cached radios) stay usable, and it isn't rebuilt on every restart.
pub(crate) fn keep_mta() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        // The cookie is never given back: the MTA lives as long as the process (as before).
        let _ = CoIncrementMTAUsage();
    });
}

impl Worker {
    pub(crate) const fn new(name: &'static str) -> Worker {
        Worker::keeping(name, never, nothing)
    }

    pub(crate) const fn keeping(name: &'static str, busy: fn() -> bool, release: fn()) -> Worker {
        Worker { name, tx: Mutex::new(None), busy, release }
    }

    pub(crate) fn run(&'static self, job: impl FnOnce() + Send + 'static) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let mut g = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = channel::<Job>();
            keep_mta();
            let spawned = std::thread::Builder::new().name(self.name.into()).spawn(move || self.serve(id, rx));
            if spawned.is_err() {
                log(&format!("could not start worker {}", self.name));
                return;
            }
            *g = Some((id, tx));
        }
        if let Some((_, tx)) = g.as_ref() {
            if tx.send(Box::new(job)).is_err() {
                // The thread is gone (a job panicked): start a fresh one next time. The job is
                // dropped here; its `Guard` (if any) clears its coalescing flag.
                *g = None;
            }
        }
    }

    fn serve(&'static self, id: u32, rx: Receiver<Job>) {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        loop {
            // Holding something live it just sleeps (no wake-ups); otherwise at most IDLE_EXIT.
            let job = if (self.busy)() {
                rx.recv().ok()
            } else {
                match rx.recv_timeout(IDLE_EXIT) {
                    Ok(j) => Some(j),
                    Err(RecvTimeoutError::Disconnected) => None,
                    Err(RecvTimeoutError::Timeout) => {
                        // Decided under the send lock: a job sent before is in the queue now, and
                        // one sent after finds no sender and starts a new thread. Nothing is lost.
                        let mut g = self.tx.lock().unwrap_or_else(|e| e.into_inner());
                        match rx.try_recv() {
                            Ok(j) => Some(j),
                            Err(_) => {
                                if g.as_ref().is_some_and(|(i, _)| *i == id) {
                                    *g = None;
                                }
                                None
                            }
                        }
                    }
                }
            };
            match job {
                Some(j) => j(),
                None => break,
            }
        }
        (self.release)();
        unsafe {
            CoUninitialize();
        }
    }
}

/// Run `f` on a thread-pool thread after `ms` (once). Replaces a thread that only sleeps: while
/// waiting there is just a kernel timer. false = it couldn't be set (`f` is dropped).
pub(crate) fn after(ms: u32, f: impl FnOnce() + Send + 'static) -> bool {
    type Cb = Box<dyn FnOnce() + Send>;
    unsafe extern "system" fn fire(_i: PTP_CALLBACK_INSTANCE, ctx: *mut core::ffi::c_void, timer: PTP_TIMER) {
        let f = Box::from_raw(ctx as *mut Cb);
        // Freed once this callback has returned.
        CloseThreadpoolTimer(timer);
        f();
    }
    let ctx = Box::into_raw(Box::new(Box::new(f) as Cb));
    unsafe {
        match CreateThreadpoolTimer(Some(fire), Some(ctx as *mut _), None) {
            Ok(t) => {
                // Relative due time: negative, in 100 ns units.
                let due = -(ms as i64 * 10_000);
                let ft = FILETIME { dwLowDateTime: due as u32, dwHighDateTime: (due >> 32) as u32 };
                SetThreadpoolTimer(t, Some(&ft), 0, None);
                true
            }
            Err(_) => {
                drop(Box::from_raw(ctx));
                false
            }
        }
    }
}

/// Runs `f` when dropped unless defused. Moved into coalesced jobs so their "already queued"
/// flag is cleared even if the job never runs (worker failed to start, channel closed, panic).
struct Guard<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Guard<F> {
    fn defuse(mut self) {
        self.0 = None;
    }
}

impl<F: FnOnce()> Drop for Guard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f();
        }
    }
}

/// Queue `job` on `worker` unless one is already queued (`flag`, for bursts of events). The
/// flag is cleared when the job starts, so later events queue again; also when it never runs.
pub(crate) fn coalesced(flag: &'static AtomicBool, worker: &'static Worker, job: impl FnOnce() + Send + 'static) {
    if flag.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = Guard(Some(move || flag.store(false, Ordering::Release)));
    worker.run(move || {
        drop(guard);
        job();
    });
}

/// WLAN + radios.
pub(crate) static NET: Worker = Worker::keeping("aroot-net", net_busy, nothing);
/// WMI brightness (owns the WMI connection; slow calls never delay the others). The connection
/// goes with the thread when it exits idle.
static WMI: Worker = Worker::keeping("aroot-wmi", never, release_brightness);
/// Media sessions + power mode writes.
static MISC: Worker = Worker::keeping("aroot-misc", media_busy, release_media);

/// NET holds the Wi-Fi watch, the Bluetooth radio subscription or a join being watched.
fn net_busy() -> bool {
    WLAN.with(|w| w.borrow().is_some()) || BT_WATCH.with(|w| w.borrow().is_some()) || super::wlan::join_pending()
}

/// Wait (on a worker thread only!) for a WinRT async operation, with a timeout.
macro_rules! wait {
    ($op:expr, $ms:expr) => {{
        match $op {
            Ok(op) => {
                let (tx, rx) = std::sync::mpsc::channel::<()>();
                if op
                    .when(move |_| {
                        let _ = tx.send(());
                    })
                    .is_ok()
                    && rx.recv_timeout(std::time::Duration::from_millis($ms)).is_ok()
                {
                    op.GetResults().ok()
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    }};
}
pub(crate) use wait;

// ---------------------------------------------------------------- volume (UI thread, in-proc COM)

/// Context of our own volume changes: their change notifications are ignored.
const OWN_CTX: GUID = GUID::from_u128(0x5a2b6c1e_93d4_4f0b_8e6a_a7c0de11b0b1);

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeCb {
    _p: (),
}

impl IAudioEndpointVolumeCallback_Impl for VolumeCb_Impl {
    fn OnNotify(&self, p: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if let Some(d) = unsafe { p.as_ref() } {
            if d.guidEventContext != OWN_CTX {
                post(Res::Volume(d.fMasterVolume, d.bMuted.as_bool()));
            }
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceCb {
    _p: (),
}

impl IMMNotificationClient_Impl for DeviceCb_Impl {
    // The Sound detail lists the outputs: it re-reads them when one comes or goes.
    fn OnDeviceStateChanged(&self, _id: &PCWSTR, _state: DEVICE_STATE) -> Result<()> {
        super::devices::audio_list_changed();
        post(Res::AudioList);
        Ok(())
    }
    fn OnDeviceAdded(&self, _id: &PCWSTR) -> Result<()> {
        super::devices::audio_list_changed();
        post(Res::AudioList);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _id: &PCWSTR) -> Result<()> {
        super::devices::audio_list_changed();
        post(Res::AudioList);
        Ok(())
    }
    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, role: ERole, _id: &PCWSTR) -> Result<()> {
        if flow == eRender && role == eConsole {
            post(Res::AudioDevice);
        }
        Ok(())
    }
    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> Result<()> {
        Ok(())
    }
}

/// The default playback endpoint. Re-acquired on every panel open and whenever the default
/// device changes, so headphones / Bluetooth headsets are followed.
pub struct Audio {
    en: IMMDeviceEnumerator,
    ep: Option<IAudioEndpointVolume>,
    client: Option<IMMNotificationClient>,
    cb: Option<IAudioEndpointVolumeCallback>,
}

impl Audio {
    pub fn open() -> Option<Audio> {
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok()?;
            let ep = Self::endpoint(&en);
            Some(Audio { en, ep, client: None, cb: None })
        }
    }

    fn endpoint(en: &IMMDeviceEnumerator) -> Option<IAudioEndpointVolume> {
        unsafe {
            let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            dev.Activate::<IAudioEndpointVolume>(CLSCTX_INPROC_SERVER, None).ok()
        }
    }

    /// Live updates (volume keys, other apps, device switches) while the panel is open.
    pub fn watch(&mut self) {
        unsafe {
            if self.client.is_none() {
                let c: IMMNotificationClient = DeviceCb { _p: () }.into();
                if self.en.RegisterEndpointNotificationCallback(&c).is_ok() {
                    self.client = Some(c);
                }
            }
            if self.cb.is_none() {
                if let Some(ep) = &self.ep {
                    let cb: IAudioEndpointVolumeCallback = VolumeCb { _p: () }.into();
                    if ep.RegisterControlChangeNotify(&cb).is_ok() {
                        self.cb = Some(cb);
                    }
                }
            }
        }
    }

    fn unwatch_endpoint(&mut self) {
        if let (Some(ep), Some(cb)) = (&self.ep, self.cb.take()) {
            unsafe {
                let _ = ep.UnregisterControlChangeNotify(&cb);
            }
        }
    }

    /// The default device changed: switch to the new endpoint.
    pub fn reacquire(&mut self) {
        let watching = self.client.is_some();
        self.unwatch_endpoint();
        self.ep = Self::endpoint(&self.en);
        if watching {
            self.watch();
        }
    }

    pub fn read(&self) -> Option<(f32, bool)> {
        let ep = self.ep.as_ref()?;
        unsafe { Some((ep.GetMasterVolumeLevelScalar().ok()?, ep.GetMute().ok()?.as_bool())) }
    }

    /// Setting a volume > 0 un-mutes (like the Windows flyout). true = applied.
    pub fn set_volume(&self, v: f32) -> bool {
        let Some(ep) = &self.ep else { return false };
        unsafe {
            if ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), &OWN_CTX).is_err() {
                return false;
            }
            if v > 0.001 && ep.GetMute().map(|m| m.as_bool()).unwrap_or(false) {
                let _ = ep.SetMute(false, &OWN_CTX);
            }
            true
        }
    }

    pub fn toggle_mute(&self) -> bool {
        let Some(ep) = &self.ep else { return false };
        unsafe {
            let m = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
            ep.SetMute(!m, &OWN_CTX).is_ok()
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.unwatch_endpoint();
        if let Some(c) = self.client.take() {
            unsafe {
                let _ = self.en.UnregisterEndpointNotificationCallback(&c);
            }
        }
    }
}

// ---------------------------------------------------------------- brightness (WMI, laptop panel)

struct Brightness {
    svc: IWbemServices,
    path: BSTR,
    params: IWbemClassObject,
}

impl Brightness {
    fn connect() -> Option<Brightness> {
        unsafe {
            let loc: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let e = BSTR::new();
            let svc = loc.ConnectServer(&BSTR::from("ROOT\\WMI"), &e, &e, &e, 0, &e, None).ok()?;
            let _ = CoSetProxyBlanket(
                &svc,
                10, // RPC_C_AUTHN_WINNT
                0,  // RPC_C_AUTHZ_NONE
                PCWSTR::null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            );
            let obj = first(&svc, "SELECT __PATH FROM WmiMonitorBrightnessMethods WHERE Active=TRUE")?;
            let mut v = VARIANT::default();
            obj.Get(w!("__PATH"), 0, &mut v, None, None).ok()?;
            let path = BSTR::try_from(&v).ok()?;
            let mut class = None;
            svc.GetObject(&BSTR::from("WmiMonitorBrightnessMethods"), WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut class), None).ok()?;
            let mut insig = None;
            class?.GetMethod(w!("WmiSetBrightness"), 0, &mut insig, std::ptr::null_mut()).ok()?;
            let params = insig?.SpawnInstance(0).ok()?;
            Some(Brightness { svc, path, params })
        }
    }

    /// 0..1
    fn get(&self) -> Option<f32> {
        unsafe {
            let obj = first(&self.svc, "SELECT CurrentBrightness FROM WmiMonitorBrightness WHERE Active=TRUE")?;
            let mut v = VARIANT::default();
            obj.Get(w!("CurrentBrightness"), 0, &mut v, None, None).ok()?;
            Some(VariantToUInt32(&v).ok()? as f32 / 100.0)
        }
    }

    fn set(&self, x: f32) -> Result<()> {
        unsafe {
            let pct = (x.clamp(0.0, 1.0) * 100.0).round() as u8;
            // WMI wants uint32 as VT_I4 (VT_UI4 is rejected) and uint8 as VT_UI1.
            self.params.Put(w!("Timeout"), 0, &VARIANT::from(0i32), 0)?;
            self.params.Put(w!("Brightness"), 0, &VARIANT::from(pct), 0)?;
            self.svc.ExecMethod(&self.path, &BSTR::from("WmiSetBrightness"), WBEM_GENERIC_FLAG_TYPE(0), None, &self.params, None, None)
        }
    }
}

unsafe fn first(svc: &IWbemServices, q: &str) -> Option<IWbemClassObject> {
    let en = svc
        .ExecQuery(&BSTR::from("WQL"), &BSTR::from(q), WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY, None)
        .ok()?;
    let mut objs = [None];
    let mut n = 0u32;
    let _ = en.Next(2000, &mut objs, &mut n);
    if n == 0 {
        return None;
    }
    objs[0].take()
}

thread_local! {
    /// Lives on the WMI worker only (dropped when it exits idle).
    static BRIGHT: RefCell<Option<Brightness>> = const { RefCell::new(None) };
}

fn release_brightness() {
    BRIGHT.with(|b| drop(b.borrow_mut().take()));
}
/// Latest brightness the user asked for; the worker applies only the newest value.
static BRIGHT_TARGET: Mutex<Option<f32>> = Mutex::new(None);
static BRIGHT_LOGGED: AtomicBool = AtomicBool::new(false);

fn with_brightness<R>(f: impl FnOnce(&Brightness) -> Option<R>) -> Option<R> {
    BRIGHT.with(|b| {
        let mut b = b.borrow_mut();
        if b.is_none() {
            *b = Brightness::connect();
        }
        let r = b.as_ref().and_then(f);
        if r.is_none() {
            // Retry from scratch next time (WMI can be slow to start after boot / resume).
            *b = None;
        }
        r
    })
}

/// Bumped by every [`brightness_set`]: a read queued before a set is stale and dropped.
static BRIGHT_SEQ: AtomicU32 = AtomicU32::new(0);

/// Read the brightness in the background -> `Res::Bright`.
pub fn brightness_read() {
    let seq = BRIGHT_SEQ.load(Ordering::Acquire);
    WMI.run(move || {
        let v = with_brightness(|b| b.get());
        // A set was requested meanwhile: it posts the new value itself (an old read would snap
        // the slider back).
        if BRIGHT_SEQ.load(Ordering::Acquire) == seq {
            post(Res::Bright(v));
        }
    });
}

/// Set the brightness in the background. Coalesced: while WMI is busy only the latest value waits.
/// Posts `Res::Bright` with the applied value (or the real one if the set failed).
pub fn brightness_set(v: f32) {
    BRIGHT_SEQ.fetch_add(1, Ordering::AcqRel);
    let queue = {
        let mut t = BRIGHT_TARGET.lock().unwrap_or_else(|e| e.into_inner());
        let idle = t.is_none();
        *t = Some(v);
        idle
    };
    if queue {
        // If the job never runs, forget the target (else every later set thinks one is queued).
        let guard = Guard(Some(|| {
            BRIGHT_TARGET.lock().unwrap_or_else(|e| e.into_inner()).take();
        }));
        WMI.run(move || {
            let target = BRIGHT_TARGET.lock().unwrap_or_else(|e| e.into_inner()).take();
            guard.defuse();
            let Some(v) = target else { return };
            let ok = with_brightness(|b| match b.set(v) {
                Ok(()) => Some(()),
                Err(e) => {
                    if !BRIGHT_LOGGED.swap(true, Ordering::Relaxed) {
                        log(&format!("brightness: WmiSetBrightness failed: {e:?}"));
                    }
                    None
                }
            });
            if ok.is_none() {
                // Show the real value again.
                post(Res::Bright(with_brightness(|b| b.get())));
            } else if BRIGHT_TARGET.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                // Applied and nothing newer is waiting: confirm it (overrides any older read).
                post(Res::Bright(Some(v)));
            }
        });
    }
}

// ---------------------------------------------------------------- Wi-Fi (WLAN API)

#[derive(Clone, Debug, Default)]
pub struct WifiNet {
    pub ssid: String,
    /// The SSID bytes as broadcast (may not be valid UTF-8).
    pub raw: Vec<u8>,
    pub signal: u32,
    pub secure: bool,
    pub connected: bool,
    pub profile: String,
    /// Default auth / cipher from the scan (`DOT11_AUTH_ALGORITHM` / `DOT11_CIPHER_ALGORITHM`).
    pub auth: i32,
    pub cipher: i32,
}

#[derive(Clone, Debug, Default)]
pub struct WifiState {
    pub present: bool,
    pub radio_on: bool,
    pub nets: Vec<WifiNet>,
    /// A scan is running (the list may still grow).
    pub scanning: bool,
    /// Windows refused the network list: since 24H2 listing networks needs the location
    /// permission for desktop apps (Privacy & Security > Location).
    pub denied: bool,
}

impl WifiState {
    pub fn connected(&self) -> Option<&WifiNet> {
        self.nets.iter().find(|n| n.connected)
    }
}

/// An open WLAN client handle (closed on drop).
pub(crate) struct Wlan(pub(crate) HANDLE);

impl Wlan {
    pub(crate) fn open() -> Option<Wlan> {
        unsafe {
            let (mut ver, mut h) = (0u32, HANDLE::default());
            (WlanOpenHandle(2, None, &mut ver, &mut h) == 0).then_some(Wlan(h))
        }
    }

    /// The interface to use: the connected one, otherwise the first.
    pub(crate) fn iface(&self) -> Option<GUID> {
        unsafe {
            let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
            if WlanEnumInterfaces(self.0, None, &mut list) != 0 || list.is_null() {
                return None;
            }
            let n = (*list).dwNumberOfItems as usize;
            let items = std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), n);
            let g = items.iter().find(|i| i.isState == wlan_interface_state_connected).or(items.first()).map(|i| i.InterfaceGuid);
            WlanFreeMemory(list as _);
            g
        }
    }

    fn radio_on(&self, guid: &GUID) -> bool {
        unsafe {
            let mut size = 0u32;
            let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
            if WlanQueryInterface(self.0, guid, wlan_intf_opcode_radio_state, None, &mut size, &mut data, None) != 0 || data.is_null() {
                return true;
            }
            let st = &*(data as *const WLAN_RADIO_STATE);
            let n = (st.dwNumberOfPhys as usize).min(64);
            let on = n == 0
                || st.PhyRadioState[..n]
                    .iter()
                    .any(|p| p.dot11SoftwareRadioState == dot11_radio_state_on && p.dot11HardwareRadioState == dot11_radio_state_on);
            WlanFreeMemory(data);
            on
        }
    }

    fn state(&self) -> WifiState {
        let Some(guid) = self.iface() else { return WifiState::default() };
        let mut st = WifiState { present: true, radio_on: self.radio_on(&guid), nets: Vec::new(), scanning: false, denied: false };
        if !st.radio_on {
            return st;
        }
        st.scanning = SCANNING.load(Ordering::Relaxed);
        unsafe {
            let mut nl: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
            let r = WlanGetAvailableNetworkList(self.0, &guid, 0, None, &mut nl);
            // ERROR_ACCESS_DENIED: the location permission is off.
            st.denied = r == 5;
            if r == 0 && !nl.is_null() {
                let n = (*nl).dwNumberOfItems as usize;
                let items = std::slice::from_raw_parts((*nl).Network.as_ptr(), n);
                for it in items {
                    let len = (it.dot11Ssid.uSSIDLength as usize).min(32);
                    let raw = it.dot11Ssid.ucSSID[..len].to_vec();
                    let ssid = String::from_utf8_lossy(&raw).into_owned();
                    if ssid.trim().is_empty() {
                        continue;
                    }
                    let net = WifiNet {
                        ssid,
                        raw,
                        signal: it.wlanSignalQuality,
                        secure: it.bSecurityEnabled.as_bool(),
                        connected: it.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                        profile: if it.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0 { from_wide(&it.strProfileName) } else { String::new() },
                        auth: it.dot11DefaultAuthAlgorithm.0,
                        cipher: it.dot11DefaultCipherAlgorithm.0,
                    };
                    match st.nets.iter_mut().find(|x| x.raw == net.raw) {
                        Some(x) => {
                            x.signal = x.signal.max(net.signal);
                            x.connected |= net.connected;
                            if x.profile.is_empty() {
                                x.profile = net.profile;
                            }
                        }
                        None => st.nets.push(net),
                    }
                }
                WlanFreeMemory(nl as _);
            }
        }
        st.nets.sort_by(|a, b| b.connected.cmp(&a.connected).then(b.signal.cmp(&a.signal)));
        st
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        unsafe {
            WlanCloseHandle(self.0, None);
        }
    }
}

thread_local! {
    /// The watching WLAN session (notifications registered) — NET worker only.
    static WLAN: RefCell<Option<Wlan>> = const { RefCell::new(None) };
}
/// A scan was requested and hasn't completed yet.
static SCANNING: AtomicBool = AtomicBool::new(false);
/// A Wi-Fi query is already queued (notifications come in bursts).
static WIFI_QUERY: AtomicBool = AtomicBool::new(false);
/// The watching session's WLAN notifications are registered.
static WLAN_NOTIFY: AtomicBool = AtomicBool::new(false);
/// Bumped per scan (see [`scan_fallback`]).
static SCAN_GEN: AtomicU32 = AtomicU32::new(0);

/// Run `f` with the watching session, or a short-lived handle.
pub(crate) fn with_wlan<R>(f: impl FnOnce(&Wlan) -> R) -> Option<R> {
    WLAN.with(|w| match &*w.borrow() {
        Some(w) => Some(f(w)),
        None => Wlan::open().map(|w| f(&w)),
    })
}

fn ssid_of(s: &DOT11_SSID) -> String {
    let len = (s.uSSIDLength as usize).min(32);
    String::from_utf8_lossy(&s.ucSSID[..len]).into_owned()
}

/// WLAN notifications (called on a WLAN service thread): only queue work, never block.
unsafe extern "system" fn wlan_notify(d: *mut L2_NOTIFICATION_DATA, _ctx: *mut core::ffi::c_void) {
    let Some(d) = d.as_ref() else { return };
    let code = d.NotificationCode as i32;
    if d.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM {
        if code == wlan_notification_acm_scan_complete.0 || code == wlan_notification_acm_scan_fail.0 {
            SCANNING.store(false, Ordering::Relaxed);
        }
        if code == wlan_notification_acm_connection_complete.0
            && !d.pData.is_null()
            && d.dwDataSize as usize >= std::mem::offset_of!(WLAN_CONNECTION_NOTIFICATION_DATA, dwFlags)
        {
            let c = &*(d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA);
            post(Res::WifiConnect { ssid: ssid_of(&c.dot11Ssid), ok: c.wlanReasonCode == WLAN_REASON_CODE_SUCCESS });
        }
        let relevant = [
            wlan_notification_acm_scan_complete,
            wlan_notification_acm_scan_fail,
            wlan_notification_acm_connection_complete,
            wlan_notification_acm_disconnected,
            wlan_notification_acm_interface_arrival,
            wlan_notification_acm_interface_removal,
            wlan_notification_acm_scan_list_refresh,
            wlan_notification_acm_network_available,
            wlan_notification_acm_network_not_available,
        ];
        if relevant.iter().any(|c| c.0 == code) {
            wifi_refresh();
        }
    } else if d.NotificationSource == WLAN_NOTIFICATION_SOURCE_MSM
        && [wlan_notification_msm_radio_state_change, wlan_notification_msm_connected, wlan_notification_msm_disconnected].iter().any(|c| c.0 == code)
    {
        wifi_refresh();
    }
}

/// Start watching Wi-Fi (panel opened): live updates via WLAN notifications until
/// [`wifi_unwatch`]. `scan` = also scan for networks (Wi-Fi panel). Posts `Res::Wifi`.
pub fn wifi_watch(scan: bool) {
    NET.run(move || {
        WLAN.with(|w| {
            let mut w = w.borrow_mut();
            if w.is_none() {
                if let Some(s) = Wlan::open() {
                    let r = unsafe {
                        WlanRegisterNotification(
                            s.0,
                            WLAN_NOTIFICATION_SOURCE_ACM | WLAN_NOTIFICATION_SOURCE_MSM,
                            true,
                            Some(wlan_notify),
                            None,
                            None,
                            None,
                        )
                    };
                    if r != 0 {
                        log(&format!("WlanRegisterNotification failed: {r}"));
                    }
                    WLAN_NOTIFY.store(r == 0, Ordering::Relaxed);
                    *w = Some(s);
                }
            }
            let Some(s) = w.as_ref() else {
                post(Res::Wifi(WifiState::default()));
                return;
            };
            if scan {
                if let Some(g) = s.iface() {
                    if s.radio_on(&g) && unsafe { WlanScan(s.0, &g, None, None, None) } == 0 {
                        SCANNING.store(true, Ordering::Relaxed);
                        scan_fallback();
                    }
                }
            }
            post(Res::Wifi(s.state()));
        });
    });
}

/// Without notifications no "scan complete" ever arrives: after a while assume the scan is
/// done and re-query once (also a safety net if the notification is lost). Only the newest
/// scan's timer acts.
fn scan_fallback() {
    let gen = SCAN_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    let ms = if WLAN_NOTIFY.load(Ordering::Relaxed) { 10_000 } else { 4_000 };
    let set = after(ms, move || {
        if SCAN_GEN.load(Ordering::Acquire) == gen && SCANNING.swap(false, Ordering::AcqRel) {
            wifi_refresh();
        }
    });
    if !set {
        // Better a list without the spinner than "Searching…" forever.
        SCANNING.store(false, Ordering::Relaxed);
    }
}

/// Stop the live updates (panel closed / switched).
pub fn wifi_unwatch() {
    NET.run(|| {
        // Dropping the handle unregisters the notifications (waits for running callbacks,
        // which only queue work and never block).
        let s = WLAN.with(|w| w.borrow_mut().take());
        drop(s);
        SCANNING.store(false, Ordering::Relaxed);
    });
}

/// Re-read the Wi-Fi status (coalesced). Posts `Res::Wifi`.
pub fn wifi_refresh() {
    coalesced(&WIFI_QUERY, &NET, || post(Res::Wifi(with_wlan(|w| w.state()).unwrap_or_default())));
}

pub(crate) fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 => {}
            c => o.push(c),
        }
    }
    o
}

/// Profile for an open (no security) network, used as a temporary profile.
fn open_profile_xml(name: &str, raw: &[u8]) -> String {
    let hex: String = raw.iter().map(|b| format!("{b:02X}")).collect();
    let n = xml_escape(name);
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{n}</name>\
         <SSIDConfig><SSID><hex>{hex}</hex><name>{n}</name></SSID></SSIDConfig><connectionType>ESS</connectionType>\
         <connectionMode>manual</connectionMode><MSM><security><authEncryption><authentication>open</authentication>\
         <encryption>none</encryption><useOneX>false</useOneX></authEncryption></security></MSM></WLANProfile>"
    )
}

/// Connect in the background. Networks with a saved profile and open networks are joined
/// directly; false = a secured network without a profile (Windows must ask for the password).
/// The outcome arrives as `Res::WifiConnect` (WLAN notification).
pub fn wifi_connect(net: &WifiNet) -> bool {
    if net.secure && net.profile.is_empty() {
        return false;
    }
    let net = net.clone();
    NET.run(move || {
        let ok = with_wlan(|w| unsafe {
            let Some(g) = w.iface() else { return false };
            let mut ssid = DOT11_SSID { uSSIDLength: net.raw.len().min(32) as u32, ..Default::default() };
            ssid.ucSSID[..net.raw.len().min(32)].copy_from_slice(&net.raw[..net.raw.len().min(32)]);
            let (mode, text) = if net.profile.is_empty() {
                (wlan_connection_mode_temporary_profile, open_profile_xml(&net.ssid, &net.raw))
            } else {
                (wlan_connection_mode_profile, net.profile.clone())
            };
            let p = wide(&text);
            let params = WLAN_CONNECTION_PARAMETERS {
                wlanConnectionMode: mode,
                strProfile: PCWSTR(p.as_ptr()),
                pDot11Ssid: &mut ssid,
                pDesiredBssidList: std::ptr::null_mut(),
                dot11BssType: dot11_BSS_type_infrastructure,
                dwFlags: 0,
            };
            WlanConnect(w.0, &g, &params, None) == 0
        })
        .unwrap_or(false);
        if !ok {
            post(Res::WifiConnect { ssid: net.ssid, ok: false });
        }
    });
    true
}

/// Disconnect the connected interface (in the background).
pub fn wifi_disconnect() {
    NET.run(|| {
        with_wlan(|w| unsafe {
            if let Some(g) = w.iface() {
                let _ = WlanDisconnect(w.0, &g, None);
            }
        });
    });
}

// ---------------------------------------------------------------- radio (Wi-Fi / Bluetooth), NET worker

/// Radio objects are agile: the cache outlives a NET thread that exits idle (the first
/// `GetRadiosAsync` can take seconds).
static RADIOS: Mutex<Vec<Radio>> = Mutex::new(Vec::new());

thread_local! {
    static BT_WATCH: RefCell<Option<(Radio, i64)>> = const { RefCell::new(None) };
}

fn radio_kind(wifi: bool) -> RadioKind {
    if wifi {
        RadioKind::WiFi
    } else {
        RadioKind::Bluetooth
    }
}

/// Cached radio objects (the first `GetRadiosAsync` can take seconds); re-fetched when the
/// wanted kind is missing (e.g. a USB Bluetooth dongle was plugged in).
/// `None` = Windows didn't answer (timed out twice / failed): unknown, NOT "no device";
/// `Some(None)` = there really is no such radio.
fn find_radio(kind: RadioKind) -> Option<Option<Radio>> {
    let cached = RADIOS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|r| r.Kind().ok() == Some(kind)).cloned();
    if cached.is_some() {
        return Some(cached);
    }
    let list = wait!(Radio::GetRadiosAsync(), 6000).or_else(|| wait!(Radio::GetRadiosAsync(), 4000))?;
    let v: Vec<Radio> = (0..list.Size().ok()?).filter_map(|i| list.GetAt(i).ok()).collect();
    let found = v.iter().find(|r| r.Kind().ok() == Some(kind)).cloned();
    *RADIOS.lock().unwrap_or_else(|e| e.into_inner()) = v;
    Some(found)
}

fn radio_on(r: &Radio) -> bool {
    r.State().ok() == Some(RadioState::On)
}

/// Drop the cached radios after a call on one failed: the adapter behind it may be gone, or
/// back as a new device (USB dongle re-plugged, driver restarted after sleep), and the old
/// object never follows it. The next `find_radio` asks Windows again.
fn forget_radios() {
    RADIOS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Switch a radio in the background -> `Res::RadioSet` (+ `Res::Radio` with the real state).
pub fn radio_set(wifi: bool, on: bool) {
    NET.run(move || {
        let Some(r) = find_radio(radio_kind(wifi)) else {
            // Windows didn't list the radios in time: nothing changed, the panel keeps the old
            // state (no Settings, no "Unavailable").
            post(Res::RadioSet { wifi, on, result: RadioResult::TimedOut });
            return;
        };
        let result = match &r {
            None => RadioResult::NoDevice,
            Some(r) => match wait!(Radio::RequestAccessAsync(), 5000) {
                Some(s) if s == RadioAccessStatus::Allowed => {
                    let st = if on { RadioState::On } else { RadioState::Off };
                    match wait!(r.SetStateAsync(st), 8000) {
                        Some(s) if s == RadioAccessStatus::Allowed => RadioResult::Ok,
                        Some(s) if s == RadioAccessStatus::DeniedByUser || s == RadioAccessStatus::DeniedBySystem => RadioResult::Denied,
                        _ => {
                            forget_radios();
                            RadioResult::Failed
                        }
                    }
                }
                Some(_) => RadioResult::Denied,
                None => RadioResult::Failed,
            },
        };
        post(Res::RadioSet { wifi, on, result });
        post(Res::Radio { wifi, state: r.as_ref().map(radio_on) });
    });
}

/// Live Bluetooth on/off updates while the Control Center is open.
pub fn bluetooth_watch(on: bool) {
    NET.run(move || {
        if let Some((r, t)) = BT_WATCH.with(|w| w.borrow_mut().take()) {
            let _ = r.RemoveStateChanged(t);
        }
        if !on {
            return;
        }
        let find = || match find_radio(RadioKind::Bluetooth) {
            Some(Some(r)) => Some(r),
            Some(None) => {
                post(Res::Radio { wifi: false, state: None });
                None
            }
            // Timed out: keep showing the previous state (a click on an unknown state retries).
            None => None,
        };
        let Some(mut r) = find() else { return };
        if r.State().is_err() {
            // The cached radio is dead (its adapter left): watch the one Windows lists now.
            forget_radios();
            match find() {
                Some(fresh) => r = fresh,
                None => return,
            }
        }
        let h = TypedEventHandler::<Radio, IInspectable>::new(|sender, _| {
            if let Ok(r) = sender.ok() {
                post(Res::Radio { wifi: false, state: Some(radio_on(r)) });
            }
            Ok(())
        });
        if let Ok(t) = r.StateChanged(&h) {
            post(Res::Radio { wifi: false, state: Some(radio_on(&r)) });
            BT_WATCH.with(|w| *w.borrow_mut() = Some((r, t)));
        }
    });
}

// ---------------------------------------------------------------- Now Playing (MISC worker)

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaInfo {
    pub title: String,
    pub artist: String,
    /// Friendly name of the playing app.
    pub app: String,
    pub playing: bool,
    /// Artwork (decoded on the worker; `None` = the app gives none).
    pub art: Option<super::devices::Art>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaCmd {
    Prev,
    PlayPause,
    Next,
}

#[derive(Default)]
struct MediaWatch {
    mgr: Option<MediaManager>,
    mgr_token: Option<i64>,
    /// Subscribed session: (session, app id, properties token, playback token).
    session: Option<(MediaSession, String, i64, i64)>,
    watching: bool,
    /// Artwork of the last track ("app|title|artist"), decoded once per track.
    art: Option<(String, Option<super::devices::Art>)>,
}

thread_local! {
    static MEDIA: RefCell<MediaWatch> = RefCell::new(MediaWatch::default());
}

/// MISC holds media subscriptions while Now Playing is watched.
fn media_busy() -> bool {
    MEDIA.with(|m| {
        let m = m.borrow();
        m.watching || m.mgr_token.is_some() || m.session.is_some()
    })
}

fn release_media() {
    MEDIA.with(|m| drop(m.take()));
}
static MEDIA_QUERY: AtomicBool = AtomicBool::new(false);

fn media_refresh() {
    coalesced(&MEDIA_QUERY, &MISC, || {
        // Queued before the panel closed: nothing to show any more.
        if MEDIA.with(|m| m.borrow().watching) {
            post(Res::Media(media_query()));
        }
    });
}

fn unsubscribe_session(m: &mut MediaWatch) {
    if let Some((s, _, a, b)) = m.session.take() {
        let _ = s.RemoveMediaPropertiesChanged(a);
        let _ = s.RemovePlaybackInfoChanged(b);
    }
}

fn manager(m: &mut MediaWatch) -> Option<MediaManager> {
    if m.mgr.is_none() {
        m.mgr = wait!(MediaManager::RequestAsync(), 5000);
    }
    m.mgr.clone()
}

fn media_query() -> Option<MediaInfo> {
    MEDIA.with(|m| {
        let mut m = m.borrow_mut();
        let session = manager(&mut m)?.GetCurrentSession().ok();
        let Some(session) = session else {
            unsubscribe_session(&mut m);
            return None;
        };
        let aumid = session.SourceAppUserModelId().map(|s| s.to_string()).unwrap_or_default();
        // Compare the session objects, not the app id: Chrome / Edge give every media tab its own
        // session with the same AUMID. COM identity = the IUnknown pointer.
        let same = |s: &MediaSession| match (s.cast::<IUnknown>(), session.cast::<IUnknown>()) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        if m.watching && !m.session.as_ref().map(|s| same(&s.0)).unwrap_or(false) {
            unsubscribe_session(&mut m);
            let a = session.MediaPropertiesChanged(&TypedEventHandler::<MediaSession, MediaPropertiesChangedEventArgs>::new(|_, _| {
                media_refresh();
                Ok(())
            }));
            let b = session.PlaybackInfoChanged(&TypedEventHandler::<MediaSession, PlaybackInfoChangedEventArgs>::new(|_, _| {
                media_refresh();
                Ok(())
            }));
            match (a, b) {
                (Ok(a), Ok(b)) => m.session = Some((session.clone(), aumid.clone(), a, b)),
                // Half a subscription would never be removed (and every query would add
                // another): take it back.
                (a, b) => {
                    if let Ok(a) = a {
                        let _ = session.RemoveMediaPropertiesChanged(a);
                    }
                    if let Ok(b) = b {
                        let _ = session.RemovePlaybackInfoChanged(b);
                    }
                }
            }
        }
        let playing = session.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).ok() == Some(PlaybackStatus::Playing);
        let props = wait!(session.TryGetMediaPropertiesAsync(), 2500);
        let title = props.as_ref().and_then(|p| p.Title().ok()).map(|s| s.to_string()).unwrap_or_default();
        let artist = props.as_ref().and_then(|p| p.Artist().ok()).map(|s| s.to_string()).unwrap_or_default();
        if title.is_empty() && !playing {
            return None;
        }
        let key = format!("{aumid}|{title}|{artist}");
        let art = match &m.art {
            Some((k, a)) if *k == key => a.clone(),
            _ => {
                // 96 px covers the 44 DIP tile up to 200 % scaling.
                let a = props.as_ref().and_then(|p| p.Thumbnail().ok()).and_then(|t| super::devices::decode_art(&t, 96));
                // Apps often send the artwork a moment after the title: only cache a hit.
                if a.is_some() {
                    m.art = Some((key, a.clone()));
                }
                a
            }
        };
        Some(MediaInfo { title, artist, app: app_name(&aumid), playing, art })
    })
}

/// Friendly app name from a media session's AppUserModelID.
fn app_name(aumid: &str) -> String {
    let l = aumid.to_ascii_lowercase();
    let known = [
        ("spotify", "Spotify"),
        ("msedge", "Edge"),
        ("chrome", "Chrome"),
        ("308046b0af4a39cb", "Firefox"),
        ("firefox", "Firefox"),
        ("zunemusic", "Media Player"),
        ("zunevideo", "Films & TV"),
        ("applemusic", "Apple Music"),
        ("itunes", "iTunes"),
        ("vlc", "VLC"),
        ("brave", "Brave"),
        ("opera", "Opera"),
        ("discord", "Discord"),
        ("youtube", "YouTube"),
    ];
    if let Some((_, n)) = known.iter().find(|(k, _)| l.contains(k)) {
        return n.to_string();
    }
    let s = aumid.rsplit('!').next().unwrap_or(aumid);
    let s = s.trim_end_matches(".exe").trim_end_matches(".EXE");
    let s = s.rsplit(['.', '\\', '/']).next().unwrap_or(s);
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Watch Now Playing while the Control Center is open -> `Res::Media`.
pub fn media_watch(on: bool) {
    MISC.run(move || {
        MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            m.watching = on;
            if on {
                if m.mgr_token.is_none() {
                    if let Some(mgr) = manager(&mut m) {
                        m.mgr_token = mgr
                            .CurrentSessionChanged(&TypedEventHandler::<MediaManager, CurrentSessionChangedEventArgs>::new(|_, _| {
                                media_refresh();
                                Ok(())
                            }))
                            .ok();
                    }
                }
            } else {
                unsubscribe_session(&mut m);
                if let (Some(mgr), Some(t)) = (m.mgr.take(), m.mgr_token.take()) {
                    let _ = mgr.RemoveCurrentSessionChanged(t);
                }
                m.mgr = None;
                m.art = None;
            }
        });
        if on {
            post(Res::Media(media_query()));
        }
    });
}

/// Previous / play-pause / next for the current session (media keys if there is none).
pub fn media_cmd(cmd: MediaCmd) {
    MISC.run(move || {
        // None = no session / the command couldn't be sent; Some(None) = sent but no answer in
        // time (it may still run: a media key now would skip / toggle twice).
        let done: Option<Option<bool>> = MEDIA.with(|m| {
            let mut m = m.borrow_mut();
            let s = manager(&mut m)?.GetCurrentSession().ok()?;
            let op = match cmd {
                MediaCmd::Prev => s.TrySkipPreviousAsync(),
                MediaCmd::PlayPause => s.TryTogglePlayPauseAsync(),
                MediaCmd::Next => s.TrySkipNextAsync(),
            }
            .ok()?;
            let (tx, rx) = channel::<bool>();
            // A failed operation counts as "not done" (false), only silence counts as a timeout.
            if op
                .when(move |r| {
                    let _ = tx.send(r.unwrap_or(false));
                })
                .is_err()
            {
                // The command is already running; we just can't tell how it ended.
                return Some(None);
            }
            Some(rx.recv_timeout(Duration::from_millis(2500)).ok())
        });
        if matches!(done, None | Some(Some(false))) {
            let vk = match cmd {
                MediaCmd::Prev => 0xB1,
                MediaCmd::PlayPause => 0xB3,
                MediaCmd::Next => 0xB0,
            };
            crate::system::shell::send_combo(&[vk]);
        }
        media_refresh();
    });
}

// ---------------------------------------------------------------- battery & power mode

pub struct BatteryInfo {
    pub percent: u8,
    pub ac: bool,
    pub charging: bool,
    pub secs_left: Option<u32>,
    pub saver: bool,
}

pub fn battery() -> Option<BatteryInfo> {
    unsafe {
        let mut st = SYSTEM_POWER_STATUS::default();
        GetSystemPowerStatus(&mut st).ok()?;
        if st.BatteryFlag == 128 || st.BatteryFlag == 255 || st.BatteryLifePercent > 100 {
            return None;
        }
        Some(BatteryInfo {
            percent: st.BatteryLifePercent,
            ac: st.ACLineStatus == 1,
            charging: st.BatteryFlag & 8 != 0,
            secs_left: if st.BatteryLifeTime == u32::MAX { None } else { Some(st.BatteryLifeTime) },
            saver: st.SystemStatusFlag == 1,
        })
    }
}

/// Windows 11 power mode: Efficiency / Balanced / Performance (overlay scheme, same as Settings).
const POWER_MODES: [GUID; 3] = [
    GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a),
    GUID::zeroed(),
    GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238),
];
/// Older / OEM overlays mapped to the closest of the three.
const POWER_ALIASES: [(GUID, usize); 2] = [
    (GUID::from_u128(0x3af9b8d9_7c97_431d_ad78_34a8bfea439f), 0), // "Better battery" (Windows 10)
    (GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e), 1), // Balanced plan
];

type GetOverlay = unsafe extern "system" fn(*mut GUID) -> u32;
type SetOverlay = unsafe extern "system" fn(GUID) -> u32;
type ModeCallback = unsafe extern "system" fn(i32, *const core::ffi::c_void);
type RegModes = unsafe extern "system" fn(u32, ModeCallback, *const core::ffi::c_void, *mut *mut core::ffi::c_void) -> HRESULT;
type UnregModes = unsafe extern "system" fn(*mut core::ffi::c_void) -> HRESULT;

/// powrprof.dll, loaded once (0 = unavailable).
fn powrprof(name: PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
    use windows::Win32::System::LibraryLoader::*;
    static MODULE: OnceLock<isize> = OnceLock::new();
    let m = *MODULE.get_or_init(|| unsafe { LoadLibraryW(w!("powrprof.dll")).map(|m| m.0 as isize).unwrap_or(0) });
    if m == 0 {
        return None;
    }
    unsafe { GetProcAddress(HMODULE(m as *mut _), name) }
}

/// None = not supported (hide the control); Some(None) = a mode that isn't one of the three.
pub fn power_mode() -> Option<Option<usize>> {
    unsafe {
        let f: GetOverlay = std::mem::transmute(powrprof(s!("PowerGetEffectiveOverlayScheme"))?);
        let mut g = GUID::zeroed();
        if f(&mut g) != 0 {
            return None;
        }
        let known = POWER_MODES.iter().position(|m| *m == g).or_else(|| POWER_ALIASES.iter().find(|(a, _)| *a == g).map(|(_, i)| *i));
        if known.is_none() && crate::util::debug() {
            log(&format!("power mode: unknown overlay {g:?}"));
        }
        Some(known)
    }
}

/// Set the power mode in the background -> `Res::PowerMode` with the real result.
pub fn set_power_mode(i: usize) {
    MISC.run(move || {
        unsafe {
            if let Some(p) = powrprof(s!("PowerSetActiveOverlayScheme")) {
                let f: SetOverlay = std::mem::transmute(p);
                let _ = f(POWER_MODES[i.min(2)]);
            }
        }
        post(Res::PowerMode(power_mode()));
    });
}

unsafe extern "system" fn power_mode_changed(_mode: i32, _ctx: *const core::ffi::c_void) {
    post(Res::PowerMode(power_mode()));
}

/// Live power-mode updates (Settings, battery saver) while the Battery panel is open.
pub struct PowerModeWatch(*mut core::ffi::c_void);

impl PowerModeWatch {
    pub fn start() -> Option<PowerModeWatch> {
        unsafe {
            let f: RegModes = std::mem::transmute(powrprof(s!("PowerRegisterForEffectivePowerModeNotifications"))?);
            let mut h = std::ptr::null_mut();
            // EFFECTIVE_POWER_MODE_V2
            f(2, power_mode_changed, std::ptr::null(), &mut h).ok().ok()?;
            (!h.is_null()).then_some(PowerModeWatch(h))
        }
    }
}

impl Drop for PowerModeWatch {
    fn drop(&mut self) {
        unsafe {
            if let Some(p) = powrprof(s!("PowerUnregisterFromEffectivePowerModeNotifications")) {
                let f: UnregModes = std::mem::transmute(p);
                let _ = f(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------- dark mode

/// Switch apps + system to dark/light. false = the registry write failed (nothing changed).
pub fn set_dark_mode(dark: bool) -> bool {
    let v: u32 = if dark { 0 } else { 1 };
    let mut any = false;
    unsafe {
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let r = RegSetKeyValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                name,
                REG_DWORD.0,
                Some(&v as *const _ as *const _),
                4,
            );
            any |= r == ERROR_SUCCESS;
        }
    }
    if any {
        // Broadcast on a separate thread: slow windows elsewhere never block our UI.
        std::thread::spawn(|| unsafe {
            let s = wide("ImmersiveColorSet");
            let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(s.as_ptr() as isize), SMTO_ABORTIFHUNG, 300, None);
        });
    }
    any
}
