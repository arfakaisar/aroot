//! Control Center extras: paired Bluetooth devices (and connecting Bluetooth audio), audio
//! outputs (and switching the default one), Mobile Hotspot, Focus, and Now Playing artwork.
//!
//! Same rules as `controls`: everything runs on lazily started worker threads, only while the
//! Control Center is open (watchers are registered when a view needs them and removed when it
//! goes away), and results come back as `controls::Res` through `WM_APP_PANEL_ASYNC`.
//!
//! Mechanisms (all in our own process, no hooks, no injection):
//! - **Bluetooth list**: a `Windows.Devices.Enumeration` DeviceWatcher over the paired
//!   `BluetoothDevice` + `BluetoothLEDevice` selectors (association endpoints with
//!   `System.Devices.Aep.IsConnected`, so connects/disconnects arrive live). Started when the
//!   Bluetooth detail opens, stopped when it closes.
//! - **Connect / disconnect Bluetooth audio**: the KS one-shot request that Windows' own Sound
//!   settings send (the method the open-source ToothTray uses): audio endpoint (also unplugged
//!   ones) → `IDeviceTopology` → connector → the Bluetooth KS filter → `IKsControl` with
//!   `KSPROPERTY_ONESHOT_RECONNECT` / `_DISCONNECT` from `KSPROPSETID_BtAudio`.
//!   Other devices (mice, keyboards, phones) have no public connect API: they connect when they
//!   are turned on, and the panel says so. Discovery, pairing and forgetting are in `btpair`.
//! - **Default output**: `IPolicyConfig::SetDefaultEndpoint` for the console, multimedia and
//!   communications roles, the call the Windows Sound settings, SoundSwitch and EarTrumpet make
//!   (undocumented but unchanged since Vista).
//! - **Mobile Hotspot**: the public `NetworkOperatorTetheringManager` (internet connection profile).
//! - **Focus**: the public `Windows.UI.Shell.FocusSessionManager` (Windows 11 22H2+), which also
//!   turns on Do Not Disturb.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher};
use windows::Foundation::{DateTime, IPropertyValue, PropertyType, TypedEventHandler};
use windows::Networking::Connectivity::NetworkInformation;
use windows::Networking::NetworkOperators::{NetworkOperatorTetheringManager, TetheringCapability, TetheringOperationStatus, TetheringOperationalState};
use windows::Storage::Streams::IRandomAccessStreamReference;
use windows::UI::Shell::FocusSessionManager;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::{IKsControl, KSIDENTIFIER, KSIDENTIFIER_0, KSIDENTIFIER_0_0, KSPROPERTY_ONESHOT_DISCONNECT, KSPROPERTY_ONESHOT_RECONNECT, KSPROPERTY_TYPE_GET, KSPROPSETID_BtAudio};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToGUID, PropVariantToStringAlloc, PropVariantToUInt32, PROPVARIANT};
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows_collections::{IIterable, IMapView};

use super::controls::{coalesced, post, wait, Res, Worker};

/// Bluetooth list + KS requests, and Nearby Devices discovery (`btpair`).
pub(super) static BT: Worker = Worker::keeping("aroot-bt", bt_busy, release_bt);
/// Audio endpoint list + default output switch (Core Audio, in-proc COM).
static AUDIO: Worker = Worker::new("aroot-audio");
/// Mobile Hotspot + Focus (WinRT calls that can take seconds).
static CC: Worker = Worker::keeping("aroot-cc", focus_busy, nothing);

/// BT holds the paired-device watcher or the discovery watcher.
fn bt_busy() -> bool {
    BT_WATCHER.with(|w| w.borrow().is_some()) || super::btpair::scanning()
}

fn release_bt() {
    BT_FILTERS.with(|f| f.borrow_mut().take());
}

/// CC holds the Focus subscription.
fn focus_busy() -> bool {
    FOCUS.with(|f| f.borrow().is_some())
}

fn nothing() {}

// ---------------------------------------------------------------- Bluetooth devices

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtKind {
    Headphones,
    Speaker,
    Keyboard,
    Mouse,
    Gamepad,
    Phone,
    Computer,
    Watch,
    Other,
}

/// A paired Bluetooth device as the panel shows it (one row per physical device).
#[derive(Clone, Debug, PartialEq)]
pub struct BtDev {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub kind: BtKind,
    /// Bluetooth audio with a KS filter: aroot can connect / disconnect it.
    pub audio: bool,
}

/// One association endpoint (a dual-mode device has a classic and an LE one).
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    name: String,
    connected: bool,
    le: bool,
    /// "aa:bb:cc:dd:ee:ff"
    address: String,
    container: Option<GUID>,
    major: u32,
    minor: u32,
    appearance: u32,
}

const P_CONNECTED: &str = "System.Devices.Aep.IsConnected";
const P_ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const P_CONTAINER: &str = "System.Devices.Aep.ContainerId";
const P_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const P_MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const P_APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";

static BT_LIST: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
/// Bumped by every `bt_watch`: events of an older watcher are ignored.
static BT_GEN: AtomicU32 = AtomicU32::new(0);
/// The current watcher finished its first enumeration (changes are published from then on).
static BT_READY: AtomicBool = AtomicBool::new(false);
/// A publish is already queued (watcher events come in bursts).
static BT_PUBLISH: AtomicBool = AtomicBool::new(false);

/// A running `DeviceWatcher` with its handlers (Bluetooth, nearby devices, wireless displays).
/// Dropping it stops the watcher and takes the handlers off.
pub(super) struct DevWatch {
    w: DeviceWatcher,
    added: Option<i64>,
    updated: Option<i64>,
    removed: Option<i64>,
    done: Option<i64>,
}

impl DevWatch {
    /// Hook the handlers to `w` and start it. `done` = after the first enumeration (optional).
    /// None = a handler or the start failed (nothing is left hooked).
    pub(super) fn start(
        w: DeviceWatcher,
        added: impl Fn(&DeviceInformation) + Send + 'static,
        updated: impl Fn(&DeviceInformationUpdate) + Send + 'static,
        removed: impl Fn(&DeviceInformationUpdate) + Send + 'static,
        done: Option<Box<dyn Fn() + Send>>,
    ) -> Option<DevWatch> {
        let a = w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
            if let Ok(info) = info.ok() {
                added(info);
            }
            Ok(())
        }));
        let u = w.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, x| {
            if let Ok(x) = x.ok() {
                updated(x);
            }
            Ok(())
        }));
        let r = w.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, x| {
            if let Ok(x) = x.ok() {
                removed(x);
            }
            Ok(())
        }));
        let d = done.map(|f| {
            w.EnumerationCompleted(&TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
                f();
                Ok(())
            }))
        });
        let ok = a.is_ok() && u.is_ok() && r.is_ok() && d.as_ref().is_none_or(|d| d.is_ok());
        let watch = DevWatch { added: a.ok(), updated: u.ok(), removed: r.ok(), done: d.and_then(|d| d.ok()), w };
        // On failure the watch is dropped here: handlers off again.
        (ok && watch.w.Start().is_ok()).then_some(watch)
    }
}

impl Drop for DevWatch {
    fn drop(&mut self) {
        let _ = self.w.Stop();
        if let Some(t) = self.added {
            let _ = self.w.RemoveAdded(t);
        }
        if let Some(t) = self.updated {
            let _ = self.w.RemoveUpdated(t);
        }
        if let Some(t) = self.removed {
            let _ = self.w.RemoveRemoved(t);
        }
        if let Some(t) = self.done {
            let _ = self.w.RemoveEnumerationCompleted(t);
        }
    }
}

thread_local! {
    /// BT worker only.
    static BT_WATCHER: RefCell<Option<DevWatch>> = const { RefCell::new(None) };
    /// BT worker only: the Bluetooth audio KS filters of this watch session (walking every
    /// endpoint's topology is the slow part of a publish).
    static BT_FILTERS: RefCell<Option<Vec<Filter>>> = const { RefCell::new(None) };
}
/// The audio endpoints changed (a headset appeared / went): read the filters again.
static FILTERS_STALE: AtomicBool = AtomicBool::new(false);

/// Called when an audio endpoint comes, goes or changes state.
pub(super) fn audio_list_changed() {
    FILTERS_STALE.store(true, Ordering::Release);
}

/// The cached filters (BT worker only), read again when stale.
fn cached_filters() -> Vec<Filter> {
    BT_FILTERS.with(|f| {
        let mut f = f.borrow_mut();
        if FILTERS_STALE.swap(false, Ordering::AcqRel) || f.is_none() {
            *f = Some(enumerator().map(|en| bt_filters(&en)).unwrap_or_default());
        }
        f.clone().unwrap_or_default()
    })
}

fn bt_props() -> IIterable<HSTRING> {
    let v: Vec<HSTRING> = [P_CONNECTED, P_ADDRESS, P_CONTAINER, P_MAJOR, P_MINOR, P_APPEARANCE].iter().map(|s| HSTRING::from(*s)).collect();
    IIterable::from(v)
}

/// Paired classic + LE devices (association endpoints).
fn bt_selector() -> Option<HSTRING> {
    let a = BluetoothDevice::GetDeviceSelectorFromPairingState(true).ok()?;
    let b = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true).ok()?;
    Some(HSTRING::from(format!("({a}) OR ({b})")))
}

pub(super) fn lookup(map: &IMapView<HSTRING, IInspectable>, key: &str) -> Option<IPropertyValue> {
    let k = HSTRING::from(key);
    if !map.HasKey(&k).unwrap_or(false) {
        return None;
    }
    map.Lookup(&k).ok()?.cast::<IPropertyValue>().ok()
}

pub(super) fn pv_bool(v: Option<IPropertyValue>) -> Option<bool> {
    v?.GetBoolean().ok()
}

pub(super) fn pv_u32(v: Option<IPropertyValue>) -> Option<u32> {
    let v = v?;
    match v.Type().ok()? {
        PropertyType::UInt8 => v.GetUInt8().ok().map(u32::from),
        PropertyType::UInt16 => v.GetUInt16().ok().map(u32::from),
        PropertyType::UInt32 => v.GetUInt32().ok(),
        PropertyType::Int16 => v.GetInt16().ok().map(|x| x as u32),
        PropertyType::Int32 => v.GetInt32().ok().map(|x| x as u32),
        _ => None,
    }
}

fn entry(info: &DeviceInformation) -> Option<Entry> {
    let id = info.Id().ok()?.to_string();
    let name = info.Name().ok().map(|n| n.to_string()).unwrap_or_default();
    let p = info.Properties().ok()?;
    Some(Entry {
        le: id.starts_with("BluetoothLE"),
        connected: pv_bool(lookup(&p, P_CONNECTED)).unwrap_or(false),
        address: lookup(&p, P_ADDRESS).and_then(|v| v.GetString().ok()).map(|s| s.to_string()).unwrap_or_default(),
        container: lookup(&p, P_CONTAINER).and_then(|v| v.GetGuid().ok()),
        major: pv_u32(lookup(&p, P_MAJOR)).unwrap_or(0),
        minor: pv_u32(lookup(&p, P_MINOR)).unwrap_or(0),
        appearance: pv_u32(lookup(&p, P_APPEARANCE)).unwrap_or(0),
        name: if name.is_empty() { "Unknown device".into() } else { name },
        id,
    })
}

fn apply_update(e: &mut Entry, u: &DeviceInformationUpdate) {
    let Ok(p) = u.Properties() else { return };
    if let Some(c) = pv_bool(lookup(&p, P_CONNECTED)) {
        e.connected = c;
    }
    if let Some(n) = lookup(&p, "System.ItemNameDisplay").and_then(|v| v.GetString().ok()) {
        if !n.is_empty() {
            e.name = n.to_string();
        }
    }
}

fn kind_of(e: &Entry) -> BtKind {
    kind_for(e.appearance, e.major, e.minor)
}

/// Device kind from the LE appearance or the classic Class of Device (also used by `btpair`).
pub(crate) fn kind_for(appearance: u32, major: u32, minor: u32) -> BtKind {
    if appearance != 0 {
        // Bluetooth LE appearance: 10-bit category + 6-bit subcategory.
        let (cat, sub) = (appearance >> 6, appearance & 0x3F);
        let k = match cat {
            0x01 => BtKind::Phone,
            0x02 => BtKind::Computer,
            0x03 => BtKind::Watch,
            0x0F => match sub {
                1 => BtKind::Keyboard,
                2 => BtKind::Mouse,
                3 | 4 => BtKind::Gamepad,
                _ => BtKind::Other,
            },
            0x21 => BtKind::Speaker,
            0x25 => BtKind::Headphones,
            _ => BtKind::Other,
        };
        if k != BtKind::Other {
            return k;
        }
    }
    // Classic Class of Device: major + minor class.
    match major {
        1 => BtKind::Computer,
        2 => BtKind::Phone,
        4 => match minor {
            5 | 8 | 10 => BtKind::Speaker,
            _ => BtKind::Headphones,
        },
        5 if minor & 0x20 != 0 => BtKind::Mouse,
        5 if minor & 0x10 != 0 => BtKind::Keyboard,
        5 if matches!(minor & 0x0F, 1 | 2) => BtKind::Gamepad,
        7 => BtKind::Watch,
        _ => BtKind::Other,
    }
}

/// A Bluetooth KS filter behind one audio endpoint.
#[derive(Clone)]
struct Filter {
    /// MMDevice id of the KS filter (activatable as `IKsControl`).
    id: String,
    container: Option<GUID>,
}

const PKEY_DEVICE_CONTAINER: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };
const PKEY_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const PKEY_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };

enum PropOut {
    Str(String),
    Guid(GUID),
    U32(u32),
}

/// Read one property from an MMDevice's store (`want`: 0 = string, 1 = GUID, 2 = u32).
unsafe fn dev_prop(dev: &IMMDevice, key: &PROPERTYKEY, want: u8) -> Option<PropOut> {
    let store = dev.OpenPropertyStore(STGM_READ).ok()?;
    let mut v: PROPVARIANT = store.GetValue(key).ok()?;
    let out = match want {
        0 => PropVariantToStringAlloc(&v).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            s.map(PropOut::Str)
        }),
        1 => PropVariantToGUID(&v).ok().map(PropOut::Guid),
        _ => PropVariantToUInt32(&v).ok().map(PropOut::U32),
    };
    let _ = PropVariantClear(&mut v);
    out
}

unsafe fn dev_id(dev: &IMMDevice) -> Option<String> {
    let p = dev.GetId().ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s
}

/// The KS filter (adapter side of the endpoint's connector) of an audio endpoint.
unsafe fn filter_of(dev: &IMMDevice) -> Option<String> {
    let topo: IDeviceTopology = dev.Activate(CLSCTX_INPROC_SERVER, None).ok()?;
    let conn = topo.GetConnector(0).ok()?;
    let to = conn.GetConnectedTo().ok()?;
    let part: IPart = to.cast().ok()?;
    let ftopo = part.GetTopologyObject().ok()?;
    let p = ftopo.GetDeviceId().ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER).ok() }
}

/// All Bluetooth audio KS filters (render + capture endpoints, connected or not).
fn bt_filters(en: &IMMDeviceEnumerator) -> Vec<Filter> {
    let mut out: Vec<Filter> = Vec::new();
    unsafe {
        let Ok(coll) = en.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)) else { return out };
        for i in 0..coll.GetCount().unwrap_or(0) {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(fid) = filter_of(&dev) else { continue };
            let up = fid.to_ascii_uppercase();
            if !up.contains("BTH") {
                continue;
            }
            if out.iter().any(|f| f.id == fid) {
                continue;
            }
            let container = match dev_prop(&dev, &PKEY_DEVICE_CONTAINER, 1) {
                Some(PropOut::Guid(g)) => Some(g),
                _ => None,
            };
            out.push(Filter { id: fid, container });
        }
    }
    out
}

fn filter_matches(e: &Entry, f: &Filter) -> bool {
    if let (Some(a), Some(b)) = (e.container, f.container) {
        if a == b && a != GUID::zeroed() {
            return true;
        }
    }
    // A2DP filter paths carry the device address ("…_AABBCCDDEEFF_C00000000#…").
    let hex = address_key(&e.address);
    !hex.is_empty() && f.id.to_ascii_uppercase().contains(&hex)
}

/// The device's address as 12 upper-case hex digits ("" when unknown).
pub(super) fn address_key(address: &str) -> String {
    let hex: String = address.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_uppercase();
    if hex.len() == 12 && hex != "000000000000" {
        hex
    } else {
        String::new()
    }
}

/// Two endpoints of the same physical device: same container id or same address. Never by
/// name: two headsets of one model (or two "Unknown device"s) share it.
fn same_device(a: &Entry, b: &Entry) -> bool {
    let ka = a.container.filter(|g| *g != GUID::zeroed());
    let kb = b.container.filter(|g| *g != GUID::zeroed());
    if ka.is_some() && ka == kb {
        return true;
    }
    let (aa, ab) = (address_key(&a.address), address_key(&b.address));
    !aa.is_empty() && aa == ab
}

/// One row per physical device (classic + LE endpoints merged), connected first.
fn devices_from(entries: &[Entry], filters: &[Filter]) -> Vec<BtDev> {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.le);
    let mut out: Vec<(&Entry, BtDev)> = Vec::new();
    for e in sorted {
        let dev = BtDev {
            id: e.id.clone(),
            name: e.name.clone(),
            connected: e.connected,
            kind: kind_of(e),
            audio: filters.iter().any(|f| filter_matches(e, f)),
        };
        if let Some((_, d)) = out.iter_mut().find(|(first, _)| same_device(first, e)) {
            d.connected |= dev.connected;
            d.audio |= dev.audio;
            if d.kind == BtKind::Other {
                d.kind = dev.kind;
            }
            continue;
        }
        out.push((e, dev));
    }
    let mut v: Vec<BtDev> = out.into_iter().map(|(_, d)| d).collect();
    v.sort_by(|a, b| b.connected.cmp(&a.connected).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    v
}

fn bt_publish() {
    let gen = BT_GEN.load(Ordering::Acquire);
    coalesced(&BT_PUBLISH, &BT, move || {
        if BT_GEN.load(Ordering::Acquire) != gen {
            return;
        }
        let entries = BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).clone();
        post(Res::BtDevices(Some(devices_from(&entries, &cached_filters()))));
    });
}

/// Start (`true`) or stop the paired-device watcher -> `Res::BtDevices` on every change.
pub fn bt_watch(on: bool) {
    let gen = BT_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    BT.run(move || {
        drop(BT_WATCHER.with(|w| w.borrow_mut().take()));
        BT_READY.store(false, Ordering::Release);
        BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).clear();
        // A new session reads the filters again (a device may have been paired meanwhile).
        BT_FILTERS.with(|f| f.borrow_mut().take());
        if !on {
            return;
        }
        let Some(aqs) = bt_selector() else {
            post(Res::BtDevices(None));
            return;
        };
        let w = match DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&aqs, &bt_props(), DeviceInformationKind::AssociationEndpoint) {
            Ok(w) => w,
            Err(e) => {
                crate::util::log(&format!("bluetooth: device watcher failed: {e:?}"));
                post(Res::BtDevices(None));
                return;
            }
        };
        let live = move || BT_GEN.load(Ordering::Acquire) == gen;
        let publish = || {
            if BT_READY.load(Ordering::Acquire) {
                bt_publish();
            }
        };
        let watch = DevWatch::start(
            w,
            move |info| {
                if live() {
                    if let Some(e) = entry(info) {
                        let mut l = BT_LIST.lock().unwrap_or_else(|e| e.into_inner());
                        l.retain(|x| x.id != e.id);
                        l.push(e);
                    }
                    publish();
                }
            },
            move |u| {
                if live() {
                    let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                    if let Some(e) = BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|e| e.id == id) {
                        apply_update(e, u);
                    }
                    publish();
                }
            },
            move |u| {
                if live() {
                    let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                    BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).retain(|e| e.id != id);
                    publish();
                }
            },
            Some(Box::new(move || {
                if live() {
                    BT_READY.store(true, Ordering::Release);
                    bt_publish();
                }
            })),
        );
        match watch {
            Some(w) => BT_WATCHER.with(|x| *x.borrow_mut() = Some(w)),
            None => post(Res::BtDevices(None)),
        }
    });
}

/// Every paired endpoint of the device the panel shows as `id` (a dual-mode device has a
/// classic and an LE one; "Forget" removes them all).
pub fn device_ids(id: &str) -> Vec<String> {
    let l = BT_LIST.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = l.iter().find(|e| e.id == id) else { return vec![id.to_string()] };
    l.iter().filter(|x| x.id == e.id || same_device(x, e)).map(|x| x.id.clone()).collect()
}

/// Connect (`true`) or disconnect a Bluetooth audio device -> `Res::BtOp` (request sent or
/// not); the connection itself shows up through the watcher.
pub fn bt_connect(id: String, connect: bool) {
    BT.run(move || {
        let e = BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|e| e.id == id).cloned();
        let ok = match (e, enumerator()) {
            (Some(e), Some(en)) => {
                // All endpoints of the device (a headset has an A2DP and a hands-free filter).
                // `same_device`, not a bare container compare: devices without a container id
                // all carry the zero GUID, and one's request must not reach the others' filters.
                let same = BT_LIST.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|x| same_device(x, &e)).cloned().collect::<Vec<_>>();
                let mut any = false;
                for f in bt_filters(&en) {
                    if filter_matches(&e, &f) || same.iter().any(|x| filter_matches(x, &f)) {
                        any |= unsafe { ks_oneshot(&en, &f.id, connect) };
                    }
                }
                // A connection can bring new endpoints: the next publish reads the filters again.
                BT_FILTERS.with(|f| f.borrow_mut().take());
                any
            }
            _ => false,
        };
        post(Res::BtOp { id, ok });
    });
}

unsafe fn ks_oneshot(en: &IMMDeviceEnumerator, filter: &str, connect: bool) -> bool {
    let Ok(dev) = en.GetDevice(&HSTRING::from(filter)) else { return false };
    let Ok(ks) = dev.Activate::<IKsControl>(CLSCTX_ALL, None) else { return false };
    let id = if connect { KSPROPERTY_ONESHOT_RECONNECT.0 } else { KSPROPERTY_ONESHOT_DISCONNECT.0 } as u32;
    let prop = KSIDENTIFIER { Anonymous: KSIDENTIFIER_0 { Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: id, Flags: KSPROPERTY_TYPE_GET } } };
    let mut ret = 0u32;
    ks.KsProperty(&prop, std::mem::size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut ret).is_ok()
}

// ---------------------------------------------------------------- audio outputs

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutKind {
    Speakers,
    Headphones,
    Display,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioOut {
    pub id: String,
    pub name: String,
    pub default: bool,
    pub kind: OutKind,
}

#[allow(non_snake_case, dead_code)]
mod policy {
    use windows::core::*;
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::ERole;

    pub const CLSID_POLICY_CONFIG: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

    /// `IPolicyConfig` (Windows 7+), declared in full so the vtable order is right.
    #[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
    pub unsafe trait IPolicyConfig: IUnknown {
        fn GetMixFormat(&self, id: PCWSTR, f: *mut *mut core::ffi::c_void) -> HRESULT;
        fn GetDeviceFormat(&self, id: PCWSTR, default: i32, f: *mut *mut core::ffi::c_void) -> HRESULT;
        fn ResetDeviceFormat(&self, id: PCWSTR) -> HRESULT;
        fn SetDeviceFormat(&self, id: PCWSTR, a: *mut core::ffi::c_void, b: *mut core::ffi::c_void) -> HRESULT;
        fn GetProcessingPeriod(&self, id: PCWSTR, default: i32, a: *mut i64, b: *mut i64) -> HRESULT;
        fn SetProcessingPeriod(&self, id: PCWSTR, a: *mut i64) -> HRESULT;
        fn GetShareMode(&self, id: PCWSTR, m: *mut core::ffi::c_void) -> HRESULT;
        fn SetShareMode(&self, id: PCWSTR, m: *mut core::ffi::c_void) -> HRESULT;
        fn GetPropertyValue(&self, id: PCWSTR, key: *const PROPERTYKEY, v: *mut core::ffi::c_void) -> HRESULT;
        fn SetPropertyValue(&self, id: PCWSTR, key: *const PROPERTYKEY, v: *mut core::ffi::c_void) -> HRESULT;
        pub fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
        fn SetEndpointVisibility(&self, id: PCWSTR, visible: i32) -> HRESULT;
    }
}

/// An audio endpoint's id and the name Windows shows for it.
pub(super) unsafe fn dev_name(dev: &IMMDevice) -> Option<(String, String)> {
    let name = match dev_prop(dev, &PKEY_FRIENDLY_NAME, 0) {
        Some(PropOut::Str(s)) => s,
        _ => String::new(),
    };
    Some((dev_id(dev)?, name))
}

fn outputs() -> Vec<AudioOut> {
    let Some(en) = enumerator() else { return Vec::new() };
    let mut v = Vec::new();
    unsafe {
        let def = en.GetDefaultAudioEndpoint(eRender, eConsole).ok().and_then(|d| dev_id(&d)).unwrap_or_default();
        let Ok(coll) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return v };
        for i in 0..coll.GetCount().unwrap_or(0) {
            let Ok(dev) = coll.Item(i) else { continue };
            let Some(id) = dev_id(&dev) else { continue };
            let name = match dev_prop(&dev, &PKEY_FRIENDLY_NAME, 0) {
                Some(PropOut::Str(s)) => s,
                _ => "Output".into(),
            };
            // EndpointFormFactor: 1 speakers, 3 headphones, 5 headset, 9 HDMI/DisplayPort.
            let kind = match dev_prop(&dev, &PKEY_FORM_FACTOR, 2) {
                Some(PropOut::U32(1)) => OutKind::Speakers,
                Some(PropOut::U32(3 | 5)) => OutKind::Headphones,
                Some(PropOut::U32(9)) => OutKind::Display,
                _ => OutKind::Other,
            };
            v.push(AudioOut { default: id == def, id, name, kind });
        }
    }
    v
}

static OUT_QUERY: AtomicBool = AtomicBool::new(false);

/// Read the active outputs (coalesced) -> `Res::Outputs`.
pub fn outputs_read() {
    coalesced(&OUT_QUERY, &AUDIO, || post(Res::Outputs(outputs())));
}

/// Make `id` the default output for all roles -> `Res::OutputSet` + `Res::Outputs`.
pub fn output_set(id: String) {
    AUDIO.run(move || {
        let ok = unsafe {
            match CoCreateInstance::<_, policy::IPolicyConfig>(&policy::CLSID_POLICY_CONFIG, None, CLSCTX_ALL) {
                Ok(pc) => {
                    let w = HSTRING::from(id.as_str());
                    // Every role is tried, even after a failure.
                    let mut ok = true;
                    for r in [eConsole, eMultimedia, eCommunications] {
                        ok &= pc.SetDefaultEndpoint(PCWSTR(w.as_ptr()), r).is_ok();
                    }
                    ok
                }
                Err(_) => false,
            }
        };
        post(Res::OutputSet { id, ok });
        post(Res::Outputs(outputs()));
    });
}

// ---------------------------------------------------------------- Mobile Hotspot

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hotspot {
    /// Windows can share the current connection.
    pub supported: bool,
    pub on: bool,
    pub ssid: String,
    pub clients: u32,
    pub max: u32,
    /// Why it's unavailable / why the last switch failed ("" = nothing to say).
    pub note: String,
}

fn tethering() -> std::result::Result<NetworkOperatorTetheringManager, String> {
    let p = NetworkInformation::GetInternetConnectionProfile().map_err(|_| "Connect to the internet to share it".to_string())?;
    let cap = NetworkOperatorTetheringManager::GetTetheringCapabilityFromConnectionProfile(&p).map_err(|_| "Not available on this PC".to_string())?;
    if cap != TetheringCapability::Enabled {
        return Err(match cap {
            TetheringCapability::DisabledByGroupPolicy => "Turned off by your organisation",
            TetheringCapability::DisabledByHardwareLimitation => "Your Wi‑Fi adapter can’t host a hotspot",
            _ => "Not available for this connection",
        }
        .to_string());
    }
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&p).map_err(|_| "Not available on this PC".to_string())
}

fn hotspot_state() -> Hotspot {
    match tethering() {
        Ok(t) => Hotspot {
            supported: true,
            on: matches!(t.TetheringOperationalState(), Ok(s) if s == TetheringOperationalState::On || s == TetheringOperationalState::InTransition),
            ssid: t.GetCurrentAccessPointConfiguration().and_then(|c| c.Ssid()).map(|s| s.to_string()).unwrap_or_default(),
            clients: t.ClientCount().unwrap_or(0),
            max: t.MaxClientCount().unwrap_or(0),
            note: String::new(),
        },
        Err(note) => Hotspot { note, ..Default::default() },
    }
}

/// -> `Res::Hotspot`
pub fn hotspot_read() {
    CC.run(|| post(Res::Hotspot(hotspot_state())));
}

/// Start / stop sharing -> `Res::HotspotSet` with the real state afterwards.
pub fn hotspot_set(on: bool) {
    CC.run(move || {
        let note = match tethering() {
            Ok(t) => {
                let r = wait!(if on { t.StartTetheringAsync() } else { t.StopTetheringAsync() }, 20_000);
                match r.and_then(|r| r.Status().ok()) {
                    Some(s) if s == TetheringOperationStatus::Success || s == TetheringOperationStatus::AlreadyOn => String::new(),
                    Some(s) if s == TetheringOperationStatus::WiFiDeviceOff => "Turn on Wi‑Fi first".into(),
                    Some(s) if s == TetheringOperationStatus::BluetoothDeviceOff => "Turn on Bluetooth first".into(),
                    Some(s) if s == TetheringOperationStatus::OperationInProgress => "Windows is still switching it".into(),
                    Some(_) | None => if on { "Couldn’t turn on Mobile Hotspot".into() } else { "Couldn’t turn off Mobile Hotspot".into() },
                }
            }
            Err(n) => n,
        };
        let mut st = hotspot_state();
        if !note.is_empty() {
            st.note = note;
        }
        post(Res::HotspotSet(st));
    });
}

// ---------------------------------------------------------------- Focus

thread_local! {
    /// CC worker only: the manager with our IsFocusActiveChanged token.
    static FOCUS: RefCell<Option<(FocusSessionManager, i64)>> = const { RefCell::new(None) };
}

fn focus_mgr() -> Option<FocusSessionManager> {
    if !FocusSessionManager::IsSupported().unwrap_or(false) {
        return None;
    }
    FocusSessionManager::GetDefault().ok()
}

/// Who wants the live Focus state: 1 = the Control Center / Settings, 2 = the menu bar's
/// Focus item.
static FOCUS_USERS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Live Focus state while the Control Center is open -> `Res::Focus` (None = unsupported).
pub fn focus_watch(on: bool) {
    focus_users(1, on);
}

/// Live Focus state for the menu bar's Focus item (an event, nothing polled): on while the
/// bar exists, off in game mode.
pub fn focus_watch_bar(on: bool) {
    focus_users(2, on);
}

fn focus_users(bit: u8, on: bool) {
    use std::sync::atomic::Ordering;
    if on {
        FOCUS_USERS.fetch_or(bit, Ordering::Relaxed);
    } else {
        FOCUS_USERS.fetch_and(!bit, Ordering::Relaxed);
    }
    CC.run(move || {
        let users = FOCUS_USERS.load(Ordering::Relaxed);
        // One subscription for everyone: kept while anyone wants it; a new user is told the
        // state at once.
        if users != 0 {
            if let Some(m) = FOCUS.with(|f| f.borrow().as_ref().map(|(m, _)| m.clone())) {
                if on {
                    post(Res::Focus(m.IsFocusActive().ok()));
                }
                return;
            }
        }
        if let Some((m, t)) = FOCUS.with(|f| f.borrow_mut().take()) {
            let _ = m.RemoveIsFocusActiveChanged(t);
        }
        if users == 0 {
            return;
        }
        let Some(m) = focus_mgr() else {
            post(Res::Focus(None));
            return;
        };
        let t = m.IsFocusActiveChanged(&TypedEventHandler::<FocusSessionManager, IInspectable>::new(|m, _| {
            if let Ok(m) = m.ok() {
                post(Res::Focus(m.IsFocusActive().ok()));
            }
            Ok(())
        }));
        post(Res::Focus(m.IsFocusActive().ok()));
        if let Ok(t) = t {
            FOCUS.with(|f| *f.borrow_mut() = Some((m, t)));
        }
    });
}

/// Is Focus on right now? Asked once before notification banners show (never polled). The
/// answer goes to `to` as `msg` with wParam `what`, lParam 1 = on (0 = off or unsupported).
pub fn focus_ask(to: windows::Win32::Foundation::HWND, msg: u32, what: usize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
    let to = to.0 as isize;
    CC.run(move || {
        let on = focus_mgr().and_then(|m| m.IsFocusActive().ok()).unwrap_or(false);
        unsafe {
            let _ = PostMessageW(Some(HWND(to as *mut _)), msg, WPARAM(what), LPARAM(on as isize));
        }
    });
}

/// Start (for `minutes`, or Windows' default length) or end a Focus session -> `Res::FocusSet`.
pub fn focus_set(on: bool, minutes: Option<u32>) {
    CC.run(move || {
        let state = focus_mgr().and_then(|m| {
            let r = if on {
                let timed = minutes.map(|min| m.TryStartFocusSession2(datetime_in(min)));
                match timed {
                    Some(Ok(_)) => Ok(()),
                    _ => m.TryStartFocusSession().map(|_| ()),
                }
            } else {
                m.DeactivateFocus()
            };
            if let Err(e) = r {
                // Starting/ending Focus is a Limited Access Feature: Windows may refuse an app
                // without Microsoft's unlock token. Hand the switch to Windows' own page then.
                crate::util::log(&format!("focus: switch failed: {e:?}"));
                crate::system::shell::shell_open("ms-settings:quiethours", None);
            }
            m.IsFocusActive().ok()
        });
        post(Res::FocusSet(state));
    });
}

/// Now + `min` minutes as a WinRT DateTime (100 ns ticks since 1601).
fn datetime_in(min: u32) -> DateTime {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    DateTime { UniversalTime: (unix + 11_644_473_600 + min as i64 * 60) * 10_000_000 }
}

// ---------------------------------------------------------------- Now Playing artwork

/// Decoded artwork: premultiplied BGRA, square.
#[derive(Clone, Debug, PartialEq)]
pub struct Art {
    pub size: u32,
    pub px: Arc<Vec<u8>>,
}

/// Decode a media thumbnail into a `size`×`size` square (centre crop) with WIC, on a worker.
pub fn decode_art(r: &IRandomAccessStreamReference, size: u32) -> Option<Art> {
    let s = wait!(r.OpenReadAsync(), 2500)?;
    unsafe {
        let st: IStream = CreateStreamOverRandomAccessStream(&s).ok()?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let dec = wic.CreateDecoderFromStream(&st, std::ptr::null(), WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = dec.GetFrame(0).ok()?;
        let (mut w, mut h) = (0u32, 0u32);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let side = w.min(h);
        let rect = WICRect { X: ((w - side) / 2) as i32, Y: ((h - side) / 2) as i32, Width: side as i32, Height: side as i32 };
        let clip = wic.CreateBitmapClipper().ok()?;
        clip.Initialize(&frame, &rect).ok()?;
        let sc = wic.CreateBitmapScaler().ok()?;
        sc.Initialize(&clip, size, size, WICBitmapInterpolationModeHighQualityCubic).ok()?;
        let conv = wic.CreateFormatConverter().ok()?;
        conv.Initialize(&sc, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let mut px = vec![0u8; (size * size * 4) as usize];
        conv.CopyPixels(std::ptr::null(), size * 4, &mut px).ok()?;
        Some(Art { size, px: Arc::new(px) })
    }
}

// ---------------------------------------------------------------- read-only probe (--cc-render)

/// What this PC really has, read without changing anything (for `aroot --cc-render`).
#[cfg(aroot_dev)]
pub struct Probe {
    pub bt: Option<Vec<BtDev>>,
    pub outputs: Vec<AudioOut>,
    pub hotspot: Hotspot,
    pub focus: Option<bool>,
    pub log: String,
}

/// Runs on its own MTA thread and waits for it (CLI only, never in the running shell).
#[cfg(aroot_dev)]
pub fn probe() -> Probe {
    let t = super::spawn_com("aroot-probe", false, || {
        let mut log = String::new();
        let bt = bt_selector().and_then(|aqs| {
            log.push_str(&format!("bluetooth selector: {aqs}\n"));
            let r = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&aqs, &bt_props(), DeviceInformationKind::AssociationEndpoint);
            if let Err(e) = &r {
                log.push_str(&format!("bluetooth: FindAll failed: {e:?}\n"));
            }
            let list = wait!(r, 8000)?;
            let entries: Vec<Entry> = (0..list.Size().unwrap_or(0)).filter_map(|i| list.GetAt(i).ok()).filter_map(|d| entry(&d)).collect();
            for e in &entries {
                log.push_str(&format!("  aep {:?}\n", e));
            }
            let filters = enumerator().map(|en| bt_filters(&en)).unwrap_or_default();
            for f in &filters {
                log.push_str(&format!("  ks filter {} container {:?}\n", f.id, f.container));
            }
            Some(devices_from(&entries, &filters))
        });
        log.push_str(&format!("bluetooth devices: {bt:?}\n"));
        // Every endpoint's KS filter (also non-Bluetooth), to check the topology walk.
        if let Some(en) = enumerator() {
            unsafe {
                if let Ok(coll) = en.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATE_ACTIVE.0 | DEVICE_STATE_UNPLUGGED.0)) {
                    for i in 0..coll.GetCount().unwrap_or(0) {
                        if let Ok(dev) = coll.Item(i) {
                            let c = match dev_prop(&dev, &PKEY_DEVICE_CONTAINER, 1) {
                                Some(PropOut::Guid(g)) => format!("{g:?}"),
                                _ => "-".into(),
                            };
                            log.push_str(&format!("  endpoint {:?} container {c} filter {:?}\n", dev_id(&dev), filter_of(&dev)));
                        }
                    }
                }
            }
        }
        let outputs = outputs();
        log.push_str(&format!("outputs: {outputs:?}\n"));
        let hotspot = hotspot_state();
        log.push_str(&format!("hotspot: {hotspot:?}\n"));
        let focus = focus_mgr().and_then(|m| m.IsFocusActive().ok());
        log.push_str(&format!("focus supported: {:?}, active: {focus:?}\n", FocusSessionManager::IsSupported()));
        Probe { bt, outputs, hotspot, focus, log }
    });
    t.ok().and_then(|t| t.join().ok()).unwrap_or_else(|| Probe { bt: None, outputs: Vec::new(), hotspot: Hotspot::default(), focus: None, log: "probe thread panicked\n".into() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ep(id: &str, name: &str, le: bool, address: &str, container: Option<u128>) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            connected: false,
            le,
            address: address.into(),
            container: container.map(GUID::from_u128),
            major: 0,
            minor: 0,
            appearance: 0,
        }
    }

    #[test]
    fn same_name_is_not_the_same_device() {
        // Two headsets of one model: two rows, and forgetting one leaves the other.
        let l = vec![ep("a", "WH-1000XM4", false, "aa:bb:cc:dd:ee:01", Some(1)), ep("b", "WH-1000XM4", false, "aa:bb:cc:dd:ee:02", Some(2))];
        assert_eq!(devices_from(&l, &[]).len(), 2);
        assert!(!same_device(&l[0], &l[1]));
        // Classic + LE endpoints of one device: by container, or by address.
        let l = vec![ep("a", "Buds", false, "aa:bb:cc:dd:ee:01", Some(7)), ep("b", "Buds LE", true, "11:22:33:44:55:66", Some(7))];
        assert_eq!(devices_from(&l, &[]).len(), 1);
        let l = vec![ep("a", "Pad", false, "aa:bb:cc:dd:ee:01", None), ep("b", "Pad", true, "AABBCCDDEE01", None)];
        assert_eq!(devices_from(&l, &[]).len(), 1);
        // Nothing known but the name: kept apart.
        let l = vec![ep("a", "Unknown device", false, "", None), ep("b", "Unknown device", false, "", Some(0))];
        assert_eq!(devices_from(&l, &[]).len(), 2);
        // The zero container id is "none", not one shared device.
        let (a, b) = (ep("a", "Speaker", false, "aa:bb:cc:dd:ee:01", Some(0)), ep("b", "Headset", false, "aa:bb:cc:dd:ee:02", Some(0)));
        assert!(!same_device(&a, &b));
    }
}
