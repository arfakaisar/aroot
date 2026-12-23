//! Battery levels of connected Bluetooth devices (the Batteries widget; any surface may watch).
//!
//! The level comes from a device property Windows keeps on the device's nodes,
//! `DEVPKEY_Bluetooth_Battery` ({104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2, a percentage): the
//! hands-free driver fills it for headsets, Windows' LE battery driver for Bluetooth LE devices
//! (the GATT Battery Service). It is read with the Configuration Manager: nothing is sent to the
//! device, so it isn't woken and no connection is opened.
//!
//! Which devices are connected, their names and kinds come from a `DeviceWatcher` over the paired
//! devices (association endpoints, as in `devices`): it reports connects and disconnects. It runs
//! only while somebody watches. A level has no change event of its own: it is read when a device
//! connects (and once more a little later: headsets report theirs after the connection is up) and
//! whenever the caller asks (`refresh`: the clock's minute tick, resume). With no device connected
//! a refresh reads nothing. Everything runs on one worker.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind, DeviceInformationUpdate};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::Properties::{DEVPROPTYPE, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID};
use windows::Win32::Foundation::{DEVPROPKEY, HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows_collections::IIterable;

use super::controls::{after, coalesced, Worker};
use super::devices::{kind_for, lookup, pv_bool, pv_u32, BtKind, DevWatch};

/// A connected Bluetooth device that reports its battery.
#[derive(Clone, Debug, PartialEq)]
pub struct BtBattery {
    pub name: String,
    pub kind: BtKind,
    /// Percent, 0..=100.
    pub level: u8,
}

/// Who is told when `latest` changed: window, message, wParam.
pub type Target = (isize, u32, usize);

const KEY_BATTERY: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5), pid: 2 };
const KEY_CONTAINER: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c), pid: 2 };
/// The bus enumerators Bluetooth nodes hang under: classic, LE (device and its services), hands-free.
const ENUMERATORS: [PCWSTR; 4] = [w!("BTHENUM"), w!("BTHLE"), w!("BTHLEDEVICE"), w!("BTHHFENUM")];
/// A headset reports its level a few seconds after it connected.
const SETTLE_MS: u32 = 6000;

const P_CONNECTED: &str = "System.Devices.Aep.IsConnected";
const P_ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const P_CONTAINER: &str = "System.Devices.Aep.ContainerId";
const P_MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
const P_MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";
const P_APPEARANCE: &str = "System.Devices.Aep.Bluetooth.Le.Appearance";

/// A paired device's association endpoint (a dual-mode device has two, with one container).
#[derive(Clone, Debug)]
struct Entry {
    id: String,
    name: String,
    connected: bool,
    kind: BtKind,
    container: Option<GUID>,
    /// "aabbccddeeff" (as in the nodes' ids, upper case).
    address: String,
}

/// A device node that carries a level.
#[derive(Clone, Debug)]
struct Node {
    /// Upper case.
    id: String,
    container: Option<GUID>,
    level: u8,
}

static WORKER: Worker = Worker::keeping("aroot-bt-battery", busy, release);
static TARGETS: Mutex<Vec<Target>> = Mutex::new(Vec::new());
static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static LATEST: Mutex<Vec<BtBattery>> = Mutex::new(Vec::new());
/// Bumped by every start and stop: events of an older watcher are ignored.
static GEN: AtomicU32 = AtomicU32::new(0);
static READ_QUEUED: AtomicBool = AtomicBool::new(false);
static SETTLING: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The worker only.
    static WATCHER: RefCell<Option<DevWatch>> = const { RefCell::new(None) };
}

fn busy() -> bool {
    WATCHER.with(|w| w.borrow().is_some())
}

fn release() {
    WATCHER.with(|w| drop(w.borrow_mut().take()));
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start (`on`) or stop telling `to` about battery levels. The device watcher runs while there
/// is at least one target. One that joins later reads `latest` itself: it is told of changes only.
pub fn watch(to: Target, on: bool) {
    let (before, now) = {
        let mut t = lock(&TARGETS);
        let before = !t.is_empty();
        t.retain(|x| *x != to);
        if on {
            t.push(to);
        }
        (before, !t.is_empty())
    };
    if before == now {
        return;
    }
    let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
    WORKER.run(move || {
        release();
        lock(&ENTRIES).clear();
        // Turned off (or off and on) again before this ran: the later job decides.
        if !now || GEN.load(Ordering::Acquire) != gen {
            lock(&LATEST).clear();
            return;
        }
        match start(gen) {
            Some(w) => WATCHER.with(|c| *c.borrow_mut() = Some(w)),
            None => crate::util::log("bluetooth batteries: no device watcher"),
        }
    });
}

/// The levels as last read (empty while nobody watches).
pub fn latest() -> Vec<BtBattery> {
    lock(&LATEST).clone()
}

/// Read the levels again (on the worker; targets hear of it only if something changed). Does
/// nothing while nobody watches or no device is connected.
pub fn refresh() {
    if lock(&TARGETS).is_empty() || !lock(&ENTRIES).iter().any(|e| e.connected) {
        return;
    }
    queue_read();
}

fn queue_read() {
    coalesced(&READ_QUEUED, &WORKER, || {
        // Stopped meanwhile: nothing to show any more.
        if !busy() {
            return;
        }
        let entries = lock(&ENTRIES).clone();
        let nodes = if entries.iter().any(|e| e.connected) { nodes() } else { Vec::new() };
        let list = levels(&entries, &nodes);
        {
            let mut l = lock(&LATEST);
            if *l == list {
                return;
            }
            *l = list;
        }
        for (hwnd, msg, wp) in lock(&TARGETS).iter() {
            unsafe {
                let _ = PostMessageW(Some(HWND(*hwnd as *mut _)), *msg, WPARAM(*wp), LPARAM(0));
            }
        }
    });
}

/// The list of devices changed: read now, and once more when a new connection has settled.
fn changed() {
    queue_read();
    if !SETTLING.swap(true, Ordering::AcqRel) {
        let set = after(SETTLE_MS, || {
            SETTLING.store(false, Ordering::Release);
            refresh();
        });
        if !set {
            SETTLING.store(false, Ordering::Release);
        }
    }
}

// ---------------------------------------------------------------- the devices

fn start(gen: u32) -> Option<DevWatch> {
    let a = BluetoothDevice::GetDeviceSelectorFromPairingState(true).ok()?;
    let b = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true).ok()?;
    let aqs = HSTRING::from(format!("({a}) OR ({b})"));
    let props: Vec<HSTRING> = [P_CONNECTED, P_ADDRESS, P_CONTAINER, P_MAJOR, P_MINOR, P_APPEARANCE].iter().map(|s| HSTRING::from(*s)).collect();
    let w = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&aqs, &IIterable::from(props), DeviceInformationKind::AssociationEndpoint).ok()?;
    let live = move || GEN.load(Ordering::Acquire) == gen;
    DevWatch::start(
        w,
        move |info| {
            let Some(e) = entry(info).filter(|_| live()) else { return };
            let connected = e.connected;
            let mut l = lock(&ENTRIES);
            match l.iter_mut().find(|x| x.id == e.id) {
                Some(x) => *x = e,
                None => l.push(e),
            }
            drop(l);
            if connected {
                changed();
            }
        },
        move |u| {
            if live() && update(u) {
                changed();
            }
        },
        move |u| {
            if live() {
                let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                lock(&ENTRIES).retain(|e| e.id != id);
                queue_read();
            }
        },
        None,
    )
}

fn entry(info: &DeviceInformation) -> Option<Entry> {
    let p = info.Properties().ok()?;
    let n = |k| pv_u32(lookup(&p, k)).unwrap_or(0);
    Some(Entry {
        id: info.Id().ok()?.to_string(),
        name: info.Name().map(|n| n.to_string()).unwrap_or_default(),
        connected: pv_bool(lookup(&p, P_CONNECTED)).unwrap_or(false),
        kind: kind_for(n(P_APPEARANCE), n(P_MAJOR), n(P_MINOR)),
        container: lookup(&p, P_CONTAINER).and_then(|v| v.GetGuid().ok()).filter(|g| *g != GUID::zeroed()),
        address: lookup(&p, P_ADDRESS).and_then(|v| v.GetString().ok()).map(|s| plain_address(&s.to_string())).unwrap_or_default(),
    })
}

/// A property update of one device: true = it connected, disconnected or was renamed.
fn update(u: &DeviceInformationUpdate) -> bool {
    let (Ok(id), Ok(p)) = (u.Id(), u.Properties()) else { return false };
    let id = id.to_string();
    let mut l = lock(&ENTRIES);
    let Some(e) = l.iter_mut().find(|e| e.id == id) else { return false };
    let mut new = false;
    if let Some(c) = pv_bool(lookup(&p, P_CONNECTED)) {
        new |= e.connected != c;
        e.connected = c;
    }
    if let Some(n) = lookup(&p, "System.ItemNameDisplay").and_then(|v| v.GetString().ok()).map(|n| n.to_string()).filter(|n| !n.is_empty()) {
        new |= e.name != n;
        e.name = n;
    }
    new
}

/// "aa:bb:cc:dd:ee:ff" as the device nodes write it: "AABBCCDDEEFF".
fn plain_address(a: &str) -> String {
    a.chars().filter(|c| c.is_ascii_hexdigit()).collect::<String>().to_ascii_uppercase()
}

// ---------------------------------------------------------------- the levels

/// Every present Bluetooth node that carries a battery level.
fn nodes() -> Vec<Node> {
    let mut out = Vec::new();
    for en in ENUMERATORS {
        for id in node_ids(en) {
            let wide: Vec<u16> = id.encode_utf16().chain(Some(0)).collect();
            let mut inst = 0u32;
            unsafe {
                if CM_Locate_DevNodeW(&mut inst, PCWSTR(wide.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
                    continue;
                }
                let mut level = [0u8; 1];
                if !prop(inst, &KEY_BATTERY, DEVPROP_TYPE_BYTE, &mut level) || level[0] > 100 {
                    continue;
                }
                let mut g = [0u8; 16];
                let container = prop(inst, &KEY_CONTAINER, DEVPROP_TYPE_GUID, &mut g).then(|| std::ptr::read_unaligned(g.as_ptr() as *const GUID));
                out.push(Node { id: id.to_ascii_uppercase(), container, level: level[0] });
            }
        }
    }
    out
}

/// The instance ids of the present nodes under one enumerator.
fn node_ids(enumerator: PCWSTR) -> Vec<String> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    unsafe {
        let mut len = 0u32;
        if CM_Get_Device_ID_List_SizeW(&mut len, enumerator, flags) != CR_SUCCESS || len < 2 {
            return Vec::new();
        }
        // A little room for a node that comes between the two calls.
        let mut buf = vec![0u16; len as usize + 512];
        if CM_Get_Device_ID_ListW(enumerator, &mut buf, flags) != CR_SUCCESS {
            return Vec::new();
        }
        buf.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// Read a property of exactly `buf`'s size and of type `ty`.
unsafe fn prop(inst: u32, key: &DEVPROPKEY, ty: DEVPROPTYPE, buf: &mut [u8]) -> bool {
    let mut got = DEVPROPTYPE::default();
    let mut len = buf.len() as u32;
    CM_Get_DevNode_PropertyW(inst, key, &mut got, Some(buf.as_mut_ptr()), &mut len, 0) == CR_SUCCESS && got == ty && len as usize == buf.len()
}

/// The connected devices with a level, each physical device once, in the watcher's order.
fn levels(entries: &[Entry], nodes: &[Node]) -> Vec<BtBattery> {
    let mut seen: Vec<&Entry> = Vec::new();
    let mut out = Vec::new();
    for e in entries.iter().filter(|e| e.connected) {
        let same = |x: &&Entry| (x.container.is_some() && x.container == e.container) || (!x.address.is_empty() && x.address == e.address);
        if seen.iter().any(same) {
            continue;
        }
        let of = |n: &&Node| (e.container.is_some() && n.container == e.container) || (e.address.len() == 12 && n.id.contains(&e.address));
        if let Some(n) = nodes.iter().find(of) {
            seen.push(e);
            out.push(BtBattery { name: if e.name.is_empty() { "Bluetooth device".into() } else { e.name.clone() }, kind: e.kind, level: n.level });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, connected: bool, container: u128, address: &str) -> Entry {
        Entry { id: id.into(), name: id.into(), connected, kind: BtKind::Headphones, container: (container != 0).then(|| GUID::from_u128(container)), address: plain_address(address) }
    }

    fn node(id: &str, container: u128, level: u8) -> Node {
        Node { id: id.into(), container: (container != 0).then(|| GUID::from_u128(container)), level }
    }

    #[test]
    fn each_connected_device_once_with_its_level() {
        let nodes = [node(r"BTHENUM\DEV_AABBCCDDEEFF\7&1", 1, 80), node(r"BTHLE\DEV_112233445566\8&2", 0, 35), node(r"BTHLE\DEV_000000000003\8&3", 3, 55)];
        let list = [
            dev("headset", true, 1, "aa:bb:cc:dd:ee:ff"),
            // The LE half of the same headset.
            dev("headset le", true, 1, "aa:bb:cc:dd:ee:01"),
            // No container on its node: found by its address.
            dev("mouse", true, 2, "11:22:33:44:55:66"),
            // Not connected: its last level is old news.
            dev("pen", false, 3, "00:00:00:00:00:03"),
            // Connected, but it reports no level.
            dev("speaker", true, 4, "00:00:00:00:00:04"),
        ];
        let got: Vec<(String, u8)> = levels(&list, &nodes).into_iter().map(|b| (b.name, b.level)).collect();
        assert_eq!(got, vec![("headset".to_string(), 80), ("mouse".to_string(), 35)]);
        assert!(levels(&list, &[]).is_empty());
    }

    #[test]
    fn addresses() {
        assert_eq!(plain_address("aa:bb:cc:0d:ee:ff"), "AABBCC0DEEFF");
        assert_eq!(plain_address(""), "");
    }
}
