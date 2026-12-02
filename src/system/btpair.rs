//! Control Center Bluetooth, the macOS way: "Nearby Devices" (discovery), pairing with the code
//! sheets, and forgetting a device, all inside aroot instead of Windows Settings.
//!
//! Same rules as `devices` (discovery runs on its Bluetooth worker): a DeviceWatcher only while the
//! Control Center's Bluetooth view is open (stopped when it is left or the panel closes), and
//! results as `controls::Res::Bt` through `WM_APP_PANEL_ASYNC`. All public APIs, in our process:
//! - **Discovery**: a `Windows.Devices.Enumeration` DeviceWatcher over the *unpaired*
//!   `BluetoothDevice` + `BluetoothLEDevice` selectors (association endpoints; the selector asks
//!   Windows for an inquiry). Nameless, unconnectable or unpairable LE advertisements are dropped.
//! - **Pairing**: `DeviceInformationPairing.Custom` with `PairingRequested`, so Windows shows no
//!   UI of its own: aroot accepts "just works" pairing, shows the code to compare
//!   (ConfirmPinMatch) or to type on a keyboard (DisplayPin), and asks for a PIN (ProvidePin).
//!   The request handler takes a deferral and returns; the panel's answer completes it.
//!   Nothing blocks the UI thread, and the pairing worker only waits for `CreateFromIdAsync`.
//! - **Forget**: `DeviceInformationPairing.UnpairAsync` for every endpoint of the device.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationCustomPairing, DeviceInformationKind, DeviceInformationUpdate, DevicePairingKinds, DevicePairingRequestedEventArgs, DevicePairingResultStatus,
    DeviceUnpairingResultStatus, DeviceWatcher,
};
use windows::Foundation::{Deferral, TypedEventHandler};
use windows_collections::IIterable;

use super::controls::{post, wait, Res, Worker};
use super::devices::{kind_for, lookup, pv_bool, pv_u32, BtKind, BT};

/// Pairing / unpairing requests (no state of its own: exits when idle). Discovery shares the
/// paired-device worker (`devices::BT`): both only start or stop a watcher.
static PAIR: Worker = Worker::new("aroot-btpair");

// ---------------------------------------------------------------- events

/// An unpaired device that can be paired from the panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Nearby {
    pub id: String,
    pub name: String,
    pub kind: BtKind,
}

/// What the device asks for during pairing.
#[derive(Clone, Debug, PartialEq)]
pub enum Prompt {
    /// Both sides show this code: does it match? (answer with [`respond`])
    Confirm(String),
    /// Type this code on the device (a keyboard), then Return there. Already accepted here.
    Display(String),
    /// Enter the device's PIN (answer with [`respond`] and the PIN).
    Pin,
}

/// Why pairing didn't work (the panel words it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    /// Not in pairing mode, out of range, turned off, or it refused.
    NotReady,
    /// The code wasn't confirmed / typed in time.
    Timeout,
    /// The code or PIN was wrong.
    Auth,
    /// Windows didn't allow it (policy / privacy).
    Denied,
    /// The device needs a pairing kind aroot can't do (password, address): Windows Settings can.
    Unsupported,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PairResult {
    Paired,
    /// Cancelled from the panel (or the device cancelled).
    Canceled,
    Failed(Fail),
}

pub enum Event {
    /// The current nearby list (`None` = Windows can't search for devices).
    Nearby(Option<Vec<Nearby>>),
    /// Pairing attempt `seq` needs the user.
    Prompt { seq: u32, prompt: Prompt },
    /// Pairing attempt `seq` is over.
    Paired { seq: u32, result: PairResult },
    /// "Forget" of the device shown as `id` finished.
    Forgot { id: String, ok: bool },
}

fn send(e: Event) {
    post(Res::Bt(e));
}

// ---------------------------------------------------------------- discovery

#[derive(Clone, Debug)]
struct Entry {
    id: String,
    name: String,
    le: bool,
    container: Option<GUID>,
    major: u32,
    minor: u32,
    appearance: u32,
    paired: bool,
    can_pair: Option<bool>,
    connectable: Option<bool>,
}

const P_PAIRED: &str = "System.Devices.Aep.IsPaired";
const P_CANPAIR: &str = "System.Devices.Aep.CanPair";
const P_CONTAINER: &str = "System.Devices.Aep.ContainerId";
const P_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const P_MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const P_APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";
const P_CONNECTABLE: &str = "System.Devices.Aep.Bluetooth.Le.IsConnectable";

static LIST: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
/// Bumped by every `scan`: events of an older watcher are ignored.
static GEN: AtomicU32 = AtomicU32::new(0);
/// A publish is already queued (inquiry results come in bursts).
static PUBLISH: AtomicBool = AtomicBool::new(false);

struct Watch {
    w: DeviceWatcher,
    tokens: [i64; 3],
}

thread_local! {
    /// BT worker only.
    static WATCHER: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

/// Discovery is running (BT worker only): the worker must not exit idle meanwhile.
pub(super) fn scanning() -> bool {
    WATCHER.with(|w| w.borrow().is_some())
}

fn props(full: bool) -> IIterable<HSTRING> {
    let all: &[&str] = if full { &[P_PAIRED, P_CANPAIR, P_CONTAINER, P_MAJOR, P_MINOR, P_APPEARANCE, P_CONNECTABLE] } else { &[P_PAIRED, P_CONTAINER, P_MAJOR, P_MINOR] };
    let v: Vec<HSTRING> = all.iter().map(|s| HSTRING::from(*s)).collect();
    IIterable::from(v)
}

/// Unpaired classic devices (the selector issues an inquiry) and, when `le`, LE ones too.
fn selector(le: bool) -> Option<HSTRING> {
    let a = BluetoothDevice::GetDeviceSelectorFromPairingState(false).ok()?;
    if !le {
        return Some(a);
    }
    let b = BluetoothLEDevice::GetDeviceSelectorFromPairingState(false).ok()?;
    Some(HSTRING::from(format!("({a}) OR ({b})")))
}

fn entry(info: &DeviceInformation) -> Option<Entry> {
    let id = info.Id().ok()?.to_string();
    let p = info.Properties().ok()?;
    Some(Entry {
        le: id.starts_with("BluetoothLE"),
        name: info.Name().ok().map(|n| n.to_string()).unwrap_or_default(),
        container: lookup(&p, P_CONTAINER).and_then(|v| v.GetGuid().ok()),
        major: pv_u32(lookup(&p, P_MAJOR)).unwrap_or(0),
        minor: pv_u32(lookup(&p, P_MINOR)).unwrap_or(0),
        appearance: pv_u32(lookup(&p, P_APPEARANCE)).unwrap_or(0),
        paired: pv_bool(lookup(&p, P_PAIRED)).unwrap_or(false),
        can_pair: pv_bool(lookup(&p, P_CANPAIR)),
        connectable: pv_bool(lookup(&p, P_CONNECTABLE)),
        id,
    })
}

fn apply_update(e: &mut Entry, u: &DeviceInformationUpdate) {
    let Ok(p) = u.Properties() else { return };
    if let Some(n) = lookup(&p, "System.ItemNameDisplay").and_then(|v| v.GetString().ok()) {
        e.name = n.to_string();
    }
    if let Some(v) = pv_bool(lookup(&p, P_PAIRED)) {
        e.paired = v;
    }
    if let Some(v) = pv_bool(lookup(&p, P_CANPAIR)) {
        e.can_pair = Some(v);
    }
    if let Some(v) = pv_bool(lookup(&p, P_CONNECTABLE)) {
        e.connectable = Some(v);
    }
    if let Some(v) = pv_u32(lookup(&p, P_APPEARANCE)) {
        e.appearance = v;
    }
}

/// "AA:BB:CC:DD:EE:FF", "aabbccddeeff", "Bluetooth aa:bb:…", "LE-aa:bb:…": an address, not a name.
fn looks_like_address(name: &str) -> bool {
    let rest = name.trim_start_matches("Bluetooth").trim_start_matches("LE-").trim();
    let hex: String = rest.chars().filter(|c| !matches!(c, ':' | '-' | ' ' | '(' | ')')).collect();
    hex.len() == 12 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// Something worth showing: a name, not paired yet, pairable, and (LE) connectable.
fn worth_showing(e: &Entry) -> bool {
    let n = e.name.trim();
    !n.is_empty() && !e.paired && e.can_pair != Some(false) && !(e.le && e.connectable == Some(false)) && !looks_like_address(n)
}

/// One row per physical device (a dual-mode device shows up as classic + LE), in discovery
/// order so rows don't jump while the list grows.
fn nearby_from(entries: &[Entry]) -> Vec<Nearby> {
    let mut out: Vec<(Option<GUID>, bool, Nearby)> = Vec::new();
    for e in entries.iter().filter(|e| worth_showing(e)) {
        let key = e.container.filter(|g| *g != GUID::zeroed());
        let dev = Nearby { id: e.id.clone(), name: e.name.trim().to_string(), kind: kind_for(e.appearance, e.major, e.minor) };
        if let Some((_, le, d)) = out.iter_mut().find(|(k, _, d)| (key.is_some() && *k == key) || d.name.eq_ignore_ascii_case(&dev.name)) {
            // Pair the classic endpoint of a dual-mode device (audio profiles live there).
            if *le && !e.le {
                d.id = dev.id;
                *le = false;
            }
            if d.kind == BtKind::Other {
                d.kind = dev.kind;
            }
            continue;
        }
        out.push((key, e.le, dev));
    }
    out.into_iter().map(|(_, _, d)| d).collect()
}

fn publish() {
    if PUBLISH.swap(true, Ordering::AcqRel) {
        return;
    }
    let gen = GEN.load(Ordering::Acquire);
    BT.run(move || {
        PUBLISH.store(false, Ordering::Release);
        if GEN.load(Ordering::Acquire) != gen {
            return;
        }
        let list = nearby_from(&LIST.lock().unwrap_or_else(|e| e.into_inner()));
        send(Event::Nearby(Some(list)));
    });
}

fn create_watcher() -> Option<DeviceWatcher> {
    // Classic + LE with every property; fall back to fewer (older Windows) and classic only.
    for (le, full) in [(true, true), (true, false), (false, false)] {
        let Some(aqs) = selector(le) else { continue };
        match DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&aqs, &props(full), DeviceInformationKind::AssociationEndpoint) {
            Ok(w) => return Some(w),
            Err(e) => crate::util::log(&format!("bluetooth: nearby watcher (le {le}, full {full}) failed: {e:?}")),
        }
    }
    None
}

/// Start (`true`) or stop discovery -> `Event::Nearby` on every change. Runs only while the
/// Control Center's Bluetooth view is open (and not while pairing).
pub fn scan(on: bool) {
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    BT.run(move || {
        if let Some(w) = WATCHER.with(|w| w.borrow_mut().take()) {
            let _ = w.w.Stop();
            let _ = w.w.RemoveAdded(w.tokens[0]);
            let _ = w.w.RemoveUpdated(w.tokens[1]);
            let _ = w.w.RemoveRemoved(w.tokens[2]);
        }
        LIST.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if !on {
            return;
        }
        let Some(w) = create_watcher() else {
            send(Event::Nearby(None));
            return;
        };
        let live = move || GEN.load(Ordering::Acquire) == gen;
        let added = w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
            if let (true, Ok(info)) = (live(), info.ok()) {
                if let Some(e) = entry(info) {
                    let mut l = LIST.lock().unwrap_or_else(|e| e.into_inner());
                    match l.iter_mut().find(|x| x.id == e.id) {
                        Some(x) => *x = e,
                        None => l.push(e),
                    }
                }
                publish();
            }
            Ok(())
        }));
        let updated = w.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, u| {
            if let (true, Ok(u)) = (live(), u.ok()) {
                let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                if let Some(e) = LIST.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|e| e.id == id) {
                    apply_update(e, u);
                }
                publish();
            }
            Ok(())
        }));
        let removed = w.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, u| {
            if let (true, Ok(u)) = (live(), u.ok()) {
                let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                LIST.lock().unwrap_or_else(|e| e.into_inner()).retain(|e| e.id != id);
                publish();
            }
            Ok(())
        }));
        match (added, updated, removed) {
            (Ok(a), Ok(b), Ok(c)) if w.Start().is_ok() => {
                WATCHER.with(|x| *x.borrow_mut() = Some(Watch { w, tokens: [a, b, c] }));
            }
            _ => send(Event::Nearby(None)),
        }
    });
}

// ---------------------------------------------------------------- pairing

/// Numbers pairing attempts: events of an older (cancelled) attempt are ignored by the panel.
static SEQ: AtomicU32 = AtomicU32::new(0);
/// Attempts up to this number were cancelled (one still starting must not go on).
static DEAD: AtomicU32 = AtomicU32::new(0);

fn dead(seq: u32) -> bool {
    seq <= DEAD.load(Ordering::Acquire)
}

/// A request waiting for the user's answer (its deferral holds the pairing ceremony).
struct Waiting {
    seq: u32,
    args: DevicePairingRequestedEventArgs,
    deferral: Deferral,
}

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);
/// Cancels the running `PairAsync` (attempt number + the operation's Cancel).
#[allow(clippy::type_complexity)]
static RUNNING: Mutex<Option<(u32, Box<dyn FnOnce() + Send>)>> = Mutex::new(None);

fn take_waiting(seq: Option<u32>) -> Option<Waiting> {
    let mut w = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    if seq.is_none() || w.as_ref().map(|x| Some(x.seq) == seq).unwrap_or(false) {
        w.take()
    } else {
        None
    }
}

/// The ceremony asks for something (thread pool thread).
fn on_request(seq: u32, args: &DevicePairingRequestedEventArgs) {
    if dead(seq) {
        // Cancelled while Windows was starting the ceremony: decline.
        return;
    }
    let kind = args.PairingKind().unwrap_or(DevicePairingKinds::None);
    let pin = args.Pin().map(|p| p.to_string()).unwrap_or_default();
    if kind == DevicePairingKinds::ConfirmOnly {
        // "Just works" (most headphones, mice): the click on the device was the confirmation.
        let _ = args.Accept();
    } else if kind == DevicePairingKinds::DisplayPin {
        // The code is typed on the device; this side can only show it (Microsoft's sample
        // accepts right away too). Cancel cancels the whole operation.
        let _ = args.Accept();
        send(Event::Prompt { seq, prompt: Prompt::Display(pin) });
    } else if kind == DevicePairingKinds::ConfirmPinMatch || kind == DevicePairingKinds::ProvidePin {
        let Ok(deferral) = args.GetDeferral() else { return };
        // A newer request replaces an unanswered one (completing it = declining it).
        if let Some(old) = WAITING.lock().unwrap_or_else(|e| e.into_inner()).replace(Waiting { seq, args: args.clone(), deferral }) {
            let _ = old.deferral.Complete();
        }
        let prompt = if kind == DevicePairingKinds::ProvidePin { Prompt::Pin } else { Prompt::Confirm(pin) };
        send(Event::Prompt { seq, prompt });
    }
    // Anything else (password, address) isn't accepted: Windows reports a failure.
}

fn fail_of(s: DevicePairingResultStatus) -> PairResult {
    use DevicePairingResultStatus as S;
    match s {
        S::Paired | S::AlreadyPaired => PairResult::Paired,
        S::PairingCanceled | S::RejectedByHandler => PairResult::Canceled,
        S::AuthenticationTimeout => PairResult::Failed(Fail::Timeout),
        S::AuthenticationFailure | S::InvalidCeremonyData => PairResult::Failed(Fail::Auth),
        S::AccessDenied | S::AuthenticationNotAllowed => PairResult::Failed(Fail::Denied),
        S::RequiredHandlerNotRegistered | S::ProtectionLevelCouldNotBeMet => PairResult::Failed(Fail::Unsupported),
        S::NotReadyToPair | S::ConnectionRejected | S::TooManyConnections | S::NoSupportedProfiles | S::RemoteDeviceHasAssociation => PairResult::Failed(Fail::NotReady),
        _ => PairResult::Failed(Fail::Other),
    }
}

/// Pair the nearby device `id` -> `Event::Prompt` (when the device needs the user) and
/// `Event::Paired`. Returns the attempt number those events carry.
pub fn pair(id: String) -> u32 {
    let seq = SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    PAIR.run(move || {
        let done = |result: PairResult| send(Event::Paired { seq, result });
        let Some(info) = wait!(DeviceInformation::CreateFromIdAsync(&HSTRING::from(id.as_str())), 8000) else {
            return done(PairResult::Failed(Fail::NotReady));
        };
        if dead(seq) {
            return done(PairResult::Canceled);
        }
        let Ok(pairing) = info.Pairing() else { return done(PairResult::Failed(Fail::Other)) };
        if pairing.IsPaired().unwrap_or(false) {
            return done(PairResult::Paired);
        }
        let Ok(custom) = pairing.Custom() else { return done(PairResult::Failed(Fail::Other)) };
        let token = custom.PairingRequested(&TypedEventHandler::<DeviceInformationCustomPairing, DevicePairingRequestedEventArgs>::new(move |_, args| {
            if let Ok(args) = args.ok() {
                on_request(seq, args);
            }
            Ok(())
        }));
        let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ProvidePin | DevicePairingKinds::ConfirmPinMatch;
        let op = match custom.PairAsync(kinds) {
            Ok(op) => op,
            Err(e) => {
                crate::util::log(&format!("bluetooth: PairAsync failed: {e:?}"));
                if let Ok(t) = token {
                    let _ = custom.RemovePairingRequested(t);
                }
                return done(PairResult::Failed(Fail::Other));
            }
        };
        let cancel_op = op.clone();
        *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = Some((
            seq,
            Box::new(move || {
                let _ = cancel_op.Cancel();
            }),
        ));
        // Cancelled while it was being set up: stop it now.
        if dead(seq) {
            let _ = op.Cancel();
        }
        let c = custom.clone();
        let token = token.ok();
        // The device objects stay alive until the ceremony is over.
        let keep = (info, pairing);
        // Unhooks the attempt: the request handler, the cancel entry and a waiting request.
        let end = move |c: &DeviceInformationCustomPairing| {
            if let Some(t) = token {
                let _ = c.RemovePairingRequested(t);
            }
            {
                let mut run = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
                if run.as_ref().map(|x| x.0 == seq).unwrap_or(false) {
                    *run = None;
                }
            }
            if let Some(w) = take_waiting(Some(seq)) {
                let _ = w.deferral.Complete();
            }
        };
        let r = op.when(move |r| {
            let _keep = keep;
            end(&c);
            let result = match r.and_then(|r| r.Status()) {
                Ok(s) => fail_of(s),
                // Cancelled operations end with an error instead of a status.
                Err(_) => PairResult::Canceled,
            };
            if let PairResult::Failed(f) = &result {
                crate::util::log(&format!("bluetooth: pairing failed: {f:?}"));
            }
            send(Event::Paired { seq, result });
        });
        if r.is_err() {
            // No completion will come: stop the ceremony and clean up here.
            let _ = op.Cancel();
            end(&custom);
            done(PairResult::Failed(Fail::Other));
        }
    });
    seq
}

/// The user's answer to `Prompt::Confirm` (`pin` = None) or `Prompt::Pin` (the PIN).
pub fn respond(seq: u32, accept: bool, pin: Option<String>) {
    PAIR.run(move || {
        let Some(w) = take_waiting(Some(seq)) else { return };
        if accept {
            let _ = match pin {
                Some(p) => w.args.AcceptWithPin(&HSTRING::from(p)),
                None => w.args.Accept(),
            };
        }
        let _ = w.deferral.Complete();
    });
}

/// Stop pairing attempt `seq` (`None` = whatever runs: the panel closed).
pub fn cancel(seq: Option<u32>) {
    let upto = seq.unwrap_or_else(|| SEQ.load(Ordering::Acquire));
    DEAD.fetch_max(upto, Ordering::AcqRel);
    // Declining a waiting request ends the ceremony; Cancel ends a DisplayPin wait.
    if let Some(w) = take_waiting(seq) {
        let _ = w.deferral.Complete();
    }
    let run = {
        let mut r = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if seq.is_none() || r.as_ref().map(|x| Some(x.0) == seq).unwrap_or(false) {
            r.take()
        } else {
            None
        }
    };
    if let Some((_, f)) = run {
        PAIR.run(f);
    }
}

// ---------------------------------------------------------------- forget

/// Unpair every endpoint in `ids` (one physical device) -> `Event::Forgot { id: key }`.
pub fn forget(ids: Vec<String>, key: String) {
    PAIR.run(move || {
        let mut ok = !ids.is_empty();
        for id in ids {
            let r = wait!(DeviceInformation::CreateFromIdAsync(&HSTRING::from(id.as_str())), 8000).and_then(|info| {
                let p = info.Pairing().ok()?;
                if !p.IsPaired().unwrap_or(true) {
                    return Some(true);
                }
                let r = wait!(p.UnpairAsync(), 15_000)?;
                Some(matches!(r.Status(), Ok(s) if s == DeviceUnpairingResultStatus::Unpaired || s == DeviceUnpairingResultStatus::AlreadyUnpaired))
            });
            ok &= r.unwrap_or(false);
        }
        send(Event::Forgot { id: key, ok });
    });
}

// ---------------------------------------------------------------- read-only probe (--cc-render)

/// Discover for `ms` milliseconds (an inquiry; nothing is paired or connected) and return what
/// the panel would list, plus a log. CLI only, on its own thread.
pub fn probe(ms: u64) -> (Option<Vec<Nearby>>, String) {
    let t = std::thread::spawn(move || {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let mut log = format!("nearby selector: {:?}\n", selector(true).map(|s| s.to_string()));
        let Some(w) = create_watcher() else {
            log.push_str("nearby: no watcher\n");
            return (None, log);
        };
        let found: std::sync::Arc<Mutex<Vec<Entry>>> = Default::default();
        let f2 = found.clone();
        let tok = w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
            if let (Ok(info), Some(mut l)) = (info.ok(), f2.lock().ok()) {
                if let Some(e) = entry(info) {
                    l.retain(|x| x.id != e.id);
                    l.push(e);
                }
            }
            Ok(())
        }));
        if w.Start().is_err() {
            log.push_str("nearby: watcher didn't start\n");
            return (None, log);
        }
        std::thread::sleep(std::time::Duration::from_millis(ms));
        let _ = w.Stop();
        if let Ok(t) = tok {
            let _ = w.RemoveAdded(t);
        }
        let entries = found.lock().map(|l| l.clone()).unwrap_or_default();
        for e in &entries {
            log.push_str(&format!("  {} {:?}\n", if worth_showing(e) { "show" } else { "skip" }, e));
        }
        let list = nearby_from(&entries);
        log.push_str(&format!("nearby devices: {list:?}\n"));
        (Some(list), log)
    });
    t.join().unwrap_or_else(|_| (None, "nearby probe panicked\n".into()))
}
