//! Control Center › Sound: the volume of each app on the default output, and one mute for the
//! microphones calls and recordings use by default.
//!
//! Documented Core Audio only (`IAudioSessionManager2`, `ISimpleAudioVolume`,
//! `IAudioEndpointVolume`), on a worker, and only while the Control Center shows it: Windows'
//! session and volume events tell what changed, nothing polls, no stream is opened. Which app a
//! session belongs to comes from a process snapshot, so no process is opened. A game's session is
//! left alone: no level read, no listener on it, nothing set (`Rules`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

use super::controls::{coalesced, post, Res, Worker};
use super::devices::dev_name;
use super::sysinfo;
use crate::ui::icons::Pixels;

/// What the panel is told (`Res::Mix`).
pub enum News {
    /// The apps with a sound session on the default output, and the games among them (their exe
    /// names), which Aroot leaves alone.
    Apps(Vec<AppVol>, Vec<String>),
    /// The microphone (None = there is none). `failed` = Windows refused the last switch.
    Mic(Option<Mic>, bool),
    /// An app's icon, asked for with `load_icon`.
    Icon(String, Option<Arc<Pixels>>),
}

/// One app's volume.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppVol {
    /// Its exe name in lower case; empty = Windows' own sounds.
    pub key: String,
    /// As the process list spells it.
    pub exe: String,
    /// The process to name (the app a web view belongs to).
    pub pid: u32,
    /// The name the app gave its session (few do); the panel shows what the app glue makes of it.
    pub name: String,
    /// Where its icon comes from (empty = none known).
    pub icon: String,
    pub vol: f32,
    pub muted: bool,
}

/// The default microphones: the usual one and the one for calls, once when they are the same.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mic {
    /// (Name, muted).
    pub devices: Vec<(String, bool)>,
}

impl Mic {
    /// Nothing can be heard: all of them are muted.
    pub fn muted(&self) -> bool {
        self.devices.iter().all(|d| d.1)
    }

    /// What stands under "Mute Microphone". One muted of two isn't "muted", and it says so.
    pub fn sub(&self) -> String {
        let of = |on: bool| self.devices.iter().filter(|d| d.1 == on).map(|d| d.0.as_str()).collect::<Vec<_>>().join(", ");
        match (self.muted(), self.devices.iter().any(|d| d.1)) {
            (true, _) => "Muted".into(),
            (false, true) => format!("Still on: {}", of(false)),
            (false, false) => of(false),
        }
    }
}

/// Which programs are games (`Config::protect`).
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub games: Vec<String>,
    /// The list couldn't be read: every app might be one.
    pub all: bool,
}

impl Rules {
    fn game(&self, exe: &str, pid: u32) -> bool {
        self.all || self.games.iter().any(|g| g.eq_ignore_ascii_case(exe)) || sysinfo::is_game_pid(pid)
    }
}

/// Context of our own changes: their events are ignored.
const OWN: GUID = GUID::from_u128(0x2f0c3a5e_61d7_4b0c_9a25_c5d2e2a7b0f4);

static MIX: Worker = Worker::keeping("aroot-mixer", busy, release);
static READ: AtomicBool = AtomicBool::new(false);
static READ_MIC: AtomicBool = AtomicBool::new(false);
/// The microphones are followed (`watch_mic`): without it another default one starts no worker.
static MIC_WATCHED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Mixer {
    apps: Option<Apps>,
    mics: Option<Vec<MicEnd>>,
}

thread_local! {
    static STATE: RefCell<Mixer> = RefCell::new(Mixer::default());
}

fn busy() -> bool {
    STATE.with(|s| {
        let s = s.borrow();
        s.apps.is_some() || s.mics.is_some()
    })
}

fn release() {
    STATE.with(|s| drop(s.take()));
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok() }
}

// ---------------------------------------------------------------- apps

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
    fn OnSimpleVolumeChanged(&self, _: f32, _: BOOL, ctx: *const GUID) -> Result<()> {
        if unsafe { ctx.as_ref() } != Some(&OWN) {
            changed();
        }
        Ok(())
    }
    fn OnChannelVolumeChanged(&self, _: u32, _: *const f32, _: u32, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnGroupingParamChanged(&self, _: *const GUID, _: *const GUID) -> Result<()> {
        Ok(())
    }
    fn OnStateChanged(&self, st: AudioSessionState) -> Result<()> {
        // (Playing or silent, the app stays in the list.)
        if st == AudioSessionStateExpired {
            changed();
        }
        Ok(())
    }
    fn OnSessionDisconnected(&self, _: AudioSessionDisconnectReason) -> Result<()> {
        changed();
        Ok(())
    }
}

#[implement(IAudioSessionNotification)]
struct NewSessionCb {
    _p: (),
}

impl IAudioSessionNotification_Impl for NewSessionCb_Impl {
    fn OnSessionCreated(&self, _: Ref<IAudioSessionControl>) -> Result<()> {
        changed();
        Ok(())
    }
}

/// One session of an app that isn't a game, with our listener on it.
struct Sess {
    id: String,
    key: String,
    ctl: IAudioSessionControl2,
    vol: ISimpleAudioVolume,
    cb: IAudioSessionEvents,
}

impl Drop for Sess {
    fn drop(&mut self) {
        unsafe {
            let _ = self.ctl.UnregisterAudioSessionNotification(&self.cb);
        }
    }
}

/// The default output's sessions.
struct Apps {
    mgr: IAudioSessionManager2,
    created: IAudioSessionNotification,
    sessions: Vec<Sess>,
    rules: Rules,
}

impl Drop for Apps {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mgr.UnregisterSessionNotification(&self.created);
        }
    }
}

/// A string a COM call allocated.
unsafe fn taken(p: Result<PWSTR>) -> String {
    let Ok(p) = p else { return String::new() };
    let s = p.to_string().unwrap_or_default();
    CoTaskMemFree(Some(p.0 as *const _));
    s
}

/// The process to name for `pid`: the app a web view belongs to. `procs` = pid → (parent, exe).
fn owner(pid: u32, procs: &HashMap<u32, (u32, String)>) -> u32 {
    let mut p = pid;
    for _ in 0..8 {
        match procs.get(&p) {
            Some((parent, exe)) if exe.eq_ignore_ascii_case("msedgewebview2.exe") && procs.contains_key(parent) => p = *parent,
            _ => break,
        }
    }
    p
}

impl Apps {
    fn open(rules: Rules) -> Option<Apps> {
        unsafe {
            let dev = enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
            let mgr = dev.Activate::<IAudioSessionManager2>(CLSCTX_INPROC_SERVER, None).ok()?;
            let created: IAudioSessionNotification = NewSessionCb { _p: () }.into();
            let _ = mgr.RegisterSessionNotification(&created);
            Some(Apps { mgr, created, sessions: Vec::new(), rules })
        }
    }

    /// The apps now, one entry each (browsers have a session per window), and the games left out.
    /// (Asking for the list is also what makes Windows report new sessions.)
    fn read(&mut self) -> (Vec<AppVol>, Vec<String>) {
        let mut procs = HashMap::new();
        sysinfo::each_process(|pid, parent, exe| {
            procs.insert(pid, (parent, exe.to_string()));
        });
        let mut old = std::mem::take(&mut self.sessions);
        let (mut apps, mut games): (Vec<(bool, AppVol)>, Vec<String>) = Default::default();
        let Ok(list) = (unsafe { self.mgr.GetSessionEnumerator() }) else { return Default::default() };
        for i in 0..unsafe { list.GetCount() }.unwrap_or(0) {
            unsafe {
                let Ok(ctl) = list.GetSession(i).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                let system = ctl.IsSystemSoundsSession() == S_OK;
                let pid = if system { 0 } else { owner(ctl.GetProcessId().unwrap_or(0), &procs) };
                let exe = procs.get(&pid).map(|p| p.1.clone()).unwrap_or_default();
                // The process ended, or its name can't be had: it can't be told from a game.
                if !system && (pid == 0 || exe.is_empty()) {
                    continue;
                }
                if !system && self.rules.game(&exe, pid) {
                    if !self.rules.all && !games.contains(&exe) {
                        games.push(exe);
                    }
                    continue;
                }
                let state = ctl.GetState().unwrap_or(AudioSessionStateExpired);
                if state == AudioSessionStateExpired {
                    continue;
                }
                let id = taken(ctl.GetSessionInstanceIdentifier());
                let key = if system { String::new() } else { exe.to_lowercase() };
                let s = match old.iter().position(|s| s.id == id) {
                    Some(k) => old.swap_remove(k),
                    None => {
                        let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                        let cb: IAudioSessionEvents = SessionCb { _p: () }.into();
                        let _ = ctl.RegisterAudioSessionNotification(&cb);
                        Sess { id, key: key.clone(), ctl, vol, cb }
                    }
                };
                let (vol, muted) = (s.vol.GetMasterVolume().unwrap_or(1.0), s.vol.GetMute().is_ok_and(|m| m.as_bool()));
                let active = state == AudioSessionStateActive;
                let name = if system { String::new() } else { taken(s.ctl.GetDisplayName()) };
                self.sessions.push(s);
                // The session that plays speaks for the app.
                match apps.iter_mut().find(|a| a.1.key == key) {
                    Some(a) if a.0 || !active => {}
                    Some(a) => {
                        *a = (true, AppVol { vol, muted, ..a.1.clone() });
                    }
                    // (A resource reference such as "@%SystemRoot%\…" is no name.)
                    None => apps.push((active, AppVol { key, exe, pid, icon: String::new(), name: if name.starts_with('@') { String::new() } else { name }, vol, muted })),
                }
            }
        }
        (apps.into_iter().map(|a| a.1).collect(), games)
    }
}

/// Something about the sessions changed: read them again (any thread; nothing while not watched).
pub fn changed() {
    coalesced(&READ, &MIX, || {
        let now = STATE.with(|s| s.borrow_mut().apps.as_mut().map(|a| a.read()));
        if let Some((apps, games)) = now {
            post(Res::Mix(News::Apps(apps, games)));
        }
    });
}

/// Follow the apps' volumes on the default output -> `News::Apps`, or stop (None). Called again,
/// it moves to the output that is the default now.
pub fn watch_apps(rules: Option<Rules>) {
    MIX.run(move || {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            // The old listeners first.
            s.apps = None;
            s.apps = rules.clone().and_then(Apps::open);
        });
        if rules.is_some() {
            let now = STATE.with(|s| s.borrow_mut().apps.as_mut().map(|a| a.read()));
            let (apps, games) = now.unwrap_or_default();
            post(Res::Mix(News::Apps(apps, games)));
        }
    });
}

/// Volumes asked for and not set yet, the newest of each app.
static WANT: Mutex<Vec<(String, f32)>> = Mutex::new(Vec::new());
static SETTING: AtomicBool = AtomicBool::new(false);

/// Set an app's volume (0..1). A muted app is heard again, as with the main volume.
pub fn set_volume(key: &str, v: f32) {
    {
        let mut w = WANT.lock().unwrap_or_else(|e| e.into_inner());
        w.retain(|(k, _)| k != key);
        w.push((key.to_string(), v.clamp(0.0, 1.0)));
    }
    coalesced(&SETTING, &MIX, || {
        let want = std::mem::take(&mut *WANT.lock().unwrap_or_else(|e| e.into_inner()));
        STATE.with(|s| {
            let s = s.borrow();
            let Some(a) = &s.apps else { return };
            for (key, v) in want {
                for x in a.sessions.iter().filter(|x| x.key == key) {
                    unsafe {
                        let _ = x.vol.SetMasterVolume(v, &OWN);
                        if v > 0.001 && x.vol.GetMute().is_ok_and(|m| m.as_bool()) {
                            let _ = x.vol.SetMute(false, &OWN);
                        }
                    }
                }
            }
        });
    });
}

/// Mute an app or let it be heard again; the list as it is then follows.
pub fn set_mute(key: String, on: bool) {
    MIX.run(move || {
        STATE.with(|s| {
            let s = s.borrow();
            let Some(a) = &s.apps else { return };
            for x in a.sessions.iter().filter(|x| x.key == key) {
                unsafe {
                    let _ = x.vol.SetMute(on, &OWN);
                }
            }
        });
        changed();
    });
}

/// Load an app's icon (a file or `shell:AppsFolder\…`) -> `News::Icon`. The shell asks for a
/// single-threaded apartment, so not on the worker.
pub fn load_icon(src: String, px: i32) {
    let _ = super::spawn_com("aroot-mixer-icon", true, move || {
        let icon = crate::ui::icons::load(&src, px).map(Arc::new);
        post(Res::Mix(News::Icon(src, icon)));
    });
}

// ---------------------------------------------------------------- microphone

#[implement(IAudioEndpointVolumeCallback)]
struct MicCb {
    _p: (),
}

impl IAudioEndpointVolumeCallback_Impl for MicCb_Impl {
    fn OnNotify(&self, _: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        coalesced(&READ_MIC, &MIX, || tell_mic(false));
        Ok(())
    }
}

/// A default microphone, with our listener on its volume.
struct MicEnd {
    name: String,
    vol: IAudioEndpointVolume,
    cb: IAudioEndpointVolumeCallback,
}

impl Drop for MicEnd {
    fn drop(&mut self) {
        unsafe {
            let _ = self.vol.UnregisterControlChangeNotify(&self.cb);
        }
    }
}

/// The default microphones there are now: for recording and for calls (chat apps use the second,
/// so muting only the first would leave them on).
fn open_mics() -> Vec<MicEnd> {
    let Some(en) = enumerator() else { return Vec::new() };
    let mut ids: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for role in [eConsole, eMultimedia, eCommunications] {
        unsafe {
            let Ok(dev) = en.GetDefaultAudioEndpoint(eCapture, role) else { continue };
            let Some((id, name)) = dev_name(&dev).filter(|d| !ids.contains(&d.0)) else { continue };
            let Ok(vol) = dev.Activate::<IAudioEndpointVolume>(CLSCTX_INPROC_SERVER, None) else { continue };
            let cb: IAudioEndpointVolumeCallback = MicCb { _p: () }.into();
            let _ = vol.RegisterControlChangeNotify(&cb);
            ids.push(id);
            out.push(MicEnd { name, vol, cb });
        }
    }
    out
}

fn read_mics(mics: &[MicEnd]) -> Option<Mic> {
    let devices: Vec<(String, bool)> = mics.iter().filter_map(|m| Some((m.name.clone(), unsafe { m.vol.GetMute() }.ok()?.as_bool()))).collect();
    (!devices.is_empty()).then_some(Mic { devices })
}

fn tell_mic(failed: bool) {
    if let Some(m) = STATE.with(|s| s.borrow().mics.as_ref().map(|m| read_mics(m))) {
        post(Res::Mix(News::Mic(m, failed)));
    }
}

/// Follow the microphones' mute -> `News::Mic`, or stop.
pub fn watch_mic(on: bool) {
    MIC_WATCHED.store(on, Ordering::Release);
    MIX.run(move || {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            s.mics = None;
            s.mics = on.then(open_mics);
        });
        tell_mic(false);
    });
}

/// Another default microphone (any thread).
pub(super) fn mic_changed() {
    if !MIC_WATCHED.load(Ordering::Acquire) {
        return;
    }
    MIX.run(|| {
        let on = STATE.with(|s| {
            let mut s = s.borrow_mut();
            let on = s.mics.take().is_some();
            s.mics = on.then(open_mics);
            on
        });
        if on {
            tell_mic(false);
        }
    });
}

/// Mute every default microphone, or let them all be heard again -> `News::Mic` with what they
/// really are then.
pub fn set_mic_mute(on: bool) {
    MIX.run(move || {
        STATE.with(|s| {
            for m in s.borrow().mics.iter().flatten() {
                unsafe {
                    let _ = m.vol.SetMute(on, &OWN);
                }
            }
        });
        let now = STATE.with(|s| s.borrow().mics.as_ref().and_then(|m| read_mics(m)));
        tell_mic(now.is_some_and(|m| m.devices.iter().any(|d| d.1 != on)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_half_muted_microphone_says_so() {
        let mic = |l: &[(&str, bool)]| Mic { devices: l.iter().map(|d| (d.0.to_string(), d.1)).collect() };
        let m = mic(&[("Array", false)]);
        assert_eq!((m.muted(), m.sub().as_str()), (false, "Array"));
        let m = mic(&[("Array", true)]);
        assert_eq!((m.muted(), m.sub().as_str()), (true, "Muted"));
        let m = mic(&[("Array", true), ("Headset", false)]);
        assert_eq!((m.muted(), m.sub().as_str()), (false, "Still on: Headset"));
        assert!(mic(&[("Array", true), ("Headset", true)]).muted());
    }

    #[test]
    fn games_are_left_alone() {
        let r = Rules { games: vec!["cs2.exe".into()], all: false };
        assert!(r.game("CS2.exe", 1) && !r.game("Discord.exe", 1));
        assert!(Rules { all: true, ..r }.game("Discord.exe", 1), "the list couldn't be read");
    }

    #[test]
    fn a_web_view_belongs_to_its_app() {
        let p: HashMap<u32, (u32, String)> = [(10, (4, "ms-teams.exe".to_string())), (11, (10, "msedgewebview2.exe".to_string())), (12, (11, "msedgewebview2.exe".to_string()))].into();
        assert_eq!((owner(12, &p), owner(10, &p), owner(5, &p)), (10, 10, 5));
    }

    /// This PC's sessions and microphones, only read. `cargo test real_mixer -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_mixer() {
        super::super::controls::keep_mta();
        let rules = Rules { games: crate::config::Config::default().games, all: false };
        let Some(mut a) = Apps::open(rules) else { return println!("no output") };
        println!("{:#?}", a.read());
        println!("{:#?}", a.read().0.len());
        println!("{:?}", read_mics(&open_mics()));
    }
}
