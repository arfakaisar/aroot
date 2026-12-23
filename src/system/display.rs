//! Display controls for the Control Center (Display and Screen Mirroring views):
//!
//! - **Night Shift** = Windows Night light. Its on/off state lives in an undocumented CloudStore
//!   blob in HKCU; writing a newer blob applies it at once. We parse it strictly, write only a
//!   blob we fully recognised, and read it back; anything else makes the caller open Settings.
//!   The schedule blob is only read (for the "On until 7:00" subtitle).
//! - **Display mode** = Win+P: the current topology (`QueryDisplayConfig`, database current) and
//!   `SetDisplayConfig(SDC_TOPOLOGY_* | SDC_APPLY)` on a worker.
//! - **HDR** of the display under the panel (`DisplayConfig*DeviceInfo`, advanced colour).
//! - **Wireless displays**: a `DeviceWatcher` over Miracast receivers (Wi-Fi Direct association
//!   endpoints), running only while the Screen Mirroring view is open. Windows has no public way for a desktop app to
//!   start a Miracast session, so connecting stays with the Cast flyout (Win+K).
//!
//! Reads happen when the panel / view opens; nothing polls (0 % CPU idle).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::*;
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationKind};
use windows_collections::IIterable;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
use windows::Win32::System::Registry::*;

use super::controls::{post, Res, Worker};
#[cfg(aroot_dev)]
use super::controls::wait;
use super::devices::DevWatch;
use crate::util::from_wide;

/// Topology changes and HDR (SetDisplayConfig can take a few seconds), and the wireless-display
/// watcher (only started / stopped here: its events arrive on the thread pool).
static DISP: Worker = Worker::keeping("aroot-display", casting, nothing);

/// DISP holds the wireless-display watcher.
fn casting() -> bool {
    WATCHER.with(|w| w.borrow().is_some())
}

fn nothing() {}

/// Results for the panel (wrapped in `Res::Display`).
pub enum Msg {
    /// Displays, mode and HDR as read when the panel / view opened.
    Displays(Displays),
    /// After a display-mode switch (`ok` = Windows accepted it).
    ModeSet { ok: bool, d: Displays },
    /// After an HDR switch.
    HdrSet { ok: bool, d: Displays },
    /// Wireless displays nearby (`None` = Windows can't list them).
    Sinks(Option<Vec<String>>),
}

// ---------------------------------------------------------------- Night Shift (Night light)

const NL_STATE: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.bluelightreductionstate\\windows.data.bluelightreduction.bluelightreductionstate");
const NL_SETTINGS: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.settings\\windows.data.bluelightreduction.settings");

/// Night light as read from the registry.
#[derive(Clone, Debug, PartialEq)]
pub struct NightLight {
    pub on: bool,
    /// The schedule (from the settings blob), when it could be read.
    pub schedule: Option<Schedule>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Schedule {
    /// "Schedule night light" is switched on.
    pub active: bool,
    /// "Sunset to sunrise" instead of set hours.
    pub sunset: bool,
    pub start: (u8, u8),
    pub end: (u8, u8),
    /// Night colour temperature in kelvin (absent = Windows' default).
    pub kelvin: Option<u32>,
}

/// A tiny cursor over a CloudStore blob.
struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn new(b: &'a [u8]) -> Self {
        Cur { b, i: 0 }
    }

    /// Consume `k` if the bytes continue with it.
    fn eat(&mut self, k: &[u8]) -> bool {
        let ok = self.b[self.i..].starts_with(k);
        if ok {
            self.i += k.len();
        }
        ok
    }

    /// Little-endian base-128 number (7 bits per byte, high bit = more follows).
    fn vlq(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let x = *self.b.get(self.i)?;
            self.i += 1;
            v |= u64::from(x & 0x7f) << shift;
            if x & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }

    fn rest(&self) -> &'a [u8] {
        &self.b[self.i..]
    }
}

fn push_vlq(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// Every CloudStore value starts like this.
const HEAD: [u8; 8] = [0x43, 0x42, 0x01, 0x00, 0x0a, 0x02, 0x01, 0x00];
/// Starts the body (and its length's end marker).
const BODY_SIG: [u8; 3] = [0x43, 0x42, 0x01];

/// The outer layer of a CloudStore value: its change time (Unix seconds) and the body.
/// `body: None` = the value was created but never written (`2a 2a` form, all zeros after it).
#[derive(Debug, PartialEq)]
struct Blob<'a> {
    epoch: Option<u64>,
    body: Option<&'a [u8]>,
}

fn parse_blob(b: &[u8]) -> Option<Blob<'_>> {
    let mut c = Cur::new(b);
    if !c.eat(&HEAD) {
        return None;
    }
    if c.eat(&[0x2a, 0x2a]) {
        return c.rest().iter().all(|&x| x == 0).then_some(Blob { epoch: None, body: None });
    }
    if !c.eat(&[0x2a, 0x06]) {
        return None;
    }
    let epoch = c.vlq()?;
    if !c.eat(&[0x2a, 0x2b, 0x0e]) {
        return None;
    }
    let len = c.vlq()? as usize;
    if !c.eat(&BODY_SIG) || c.rest().len() != len {
        return None;
    }
    Some(Blob { epoch: Some(epoch), body: Some(c.rest()) })
}

/// State body: `00`, [`10 00` = on], [`d0 0a 02` = switched by hand], `c6 14` + FILETIME, `00 00 00 00`.
fn parse_state(body: &[u8]) -> Option<bool> {
    let mut c = Cur::new(body);
    if !c.eat(&[0x00]) {
        return None;
    }
    let on = c.eat(&[0x10, 0x00]);
    c.eat(&[0xd0, 0x0a, 0x02]);
    if !c.eat(&[0xc6, 0x14]) {
        return None;
    }
    c.vlq()?;
    (c.rest() == [0, 0, 0, 0]).then_some(on)
}

/// A clock time in the settings body: `ca <tag>` [`0e` hour] [`2e` minute] `00` (zeros are left out).
fn parse_time(c: &mut Cur, tag: u8) -> Option<(u8, u8)> {
    if !c.eat(&[0xca, tag]) {
        return None;
    }
    let h = if c.eat(&[0x0e]) { c.vlq()? } else { 0 };
    let m = if c.eat(&[0x2e]) { c.vlq()? } else { 0 };
    (c.eat(&[0x00]) && h < 24 && m < 60).then_some((h as u8, m as u8))
}

/// Settings body: `00`, [`02 01` = scheduled], [`c2 0a 00` = set hours], start `ca 14`, end
/// `ca 1e`, [`cf 28` + zigzag kelvin], then sunset / sunrise times (ignored).
fn parse_settings(body: &[u8]) -> Option<Schedule> {
    let mut c = Cur::new(body);
    if !c.eat(&[0x00]) {
        return None;
    }
    let active = c.eat(&[0x02, 0x01]);
    let explicit = c.eat(&[0xc2, 0x0a, 0x00]);
    let start = parse_time(&mut c, 0x14)?;
    let end = parse_time(&mut c, 0x1e)?;
    let kelvin = if c.eat(&[0xcf, 0x28]) {
        let z = c.vlq()?;
        Some(((z >> 1) as i64 ^ -((z & 1) as i64)) as u32)
    } else {
        None
    };
    Some(Schedule { active, sunset: !explicit, start, end, kelvin })
}

/// A complete state value that switches Night light on or off by hand. Its change time must be
/// newer than the stored one or Windows reverts the write (Windows itself adds 2 s).
fn build_state(on: bool, prev_epoch: Option<u64>, now: SystemTime) -> Vec<u8> {
    let d = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let filetime = d.as_secs() * 10_000_000 + u64::from(d.subsec_nanos() / 100) + 116_444_736_000_000_000;
    let mut body = vec![0x00];
    if on {
        body.extend([0x10, 0x00]);
    }
    body.extend([0xd0, 0x0a, 0x02, 0xc6, 0x14]);
    push_vlq(&mut body, filetime);
    body.extend([0, 0, 0, 0]);
    let mut out = HEAD.to_vec();
    out.extend([0x2a, 0x06]);
    push_vlq(&mut out, d.as_secs().max(prev_epoch.map_or(0, |p| p + 2)));
    out.extend([0x2a, 0x2b, 0x0e]);
    push_vlq(&mut out, body.len() as u64);
    out.extend(BODY_SIG);
    out.extend(body);
    out
}

fn reg_read(sub: PCWSTR) -> Option<Vec<u8>> {
    unsafe {
        let mut len = 0u32;
        if RegGetValueW(HKEY_CURRENT_USER, sub, w!("Data"), RRF_RT_REG_BINARY, None, None, Some(&mut len)) != ERROR_SUCCESS {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if RegGetValueW(HKEY_CURRENT_USER, sub, w!("Data"), RRF_RT_REG_BINARY, None, Some(buf.as_mut_ptr() as *mut _), Some(&mut len)) != ERROR_SUCCESS {
            return None;
        }
        buf.truncate(len as usize);
        Some(buf)
    }
}

/// The on/off state and when it last changed, from the raw state value (`None` = unknown format).
fn state_of(raw: &[u8]) -> Option<(bool, Option<u64>)> {
    let blob = parse_blob(raw)?;
    match blob.body {
        // Never switched on this account: off.
        None => Some((false, None)),
        Some(body) => Some((parse_state(body)?, blob.epoch)),
    }
}

/// Night light (a few µs of registry reads). `None` = missing or a format we don't know: the
/// caller shows a plain link to Settings instead of a toggle.
pub fn night_read() -> Option<NightLight> {
    let (on, _) = state_of(&reg_read(NL_STATE)?)?;
    let schedule = reg_read(NL_SETTINGS).and_then(|raw| parse_blob(&raw).and_then(|b| b.body.and_then(parse_settings)));
    Some(NightLight { on, schedule })
}

/// Switch Night light by hand. Re-validates the stored value first and reads it back after;
/// false = not done (unknown format or the write didn't stick): open Settings instead.
pub fn night_set(on: bool) -> bool {
    let Some((_, prev)) = reg_read(NL_STATE).and_then(|raw| state_of(&raw)) else {
        return false;
    };
    let data = build_state(on, prev, SystemTime::now());
    let r = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, NL_STATE, w!("Data"), REG_BINARY.0, Some(data.as_ptr() as *const _), data.len() as u32) };
    if r != ERROR_SUCCESS {
        crate::util::log(&format!("night light: write failed: {r:?}"));
        return false;
    }
    night_read().map(|n| n.on) == Some(on)
}

/// "7:00 AM" / "07.00" in the user's time format.
fn clock(t: (u8, u8)) -> String {
    let st = SYSTEMTIME { wYear: 2000, wMonth: 1, wDay: 1, wHour: t.0 as u16, wMinute: t.1 as u16, ..Default::default() };
    let mut buf = [0u16; 32];
    let n = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&st), PCWSTR::null(), Some(&mut buf)) };
    if n > 0 {
        from_wide(&buf)
    } else {
        format!("{}:{:02}", t.0, t.1)
    }
}

/// macOS-style subtitle: "On until 7:00 AM", "Off until Sunset", or just "On" / "Off".
pub fn night_subtitle(n: &NightLight) -> String {
    let state = if n.on { "On" } else { "Off" };
    match n.schedule {
        Some(s) if s.active && s.sunset => format!("{state} until {}", if n.on { "Sunrise" } else { "Sunset" }),
        Some(s) if s.active => format!("{state} until {}", clock(if n.on { s.end } else { s.start })),
        _ => state.into(),
    }
}

// ---------------------------------------------------------------- display mode + HDR

/// Win+P topologies, in macOS order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Duplicate.
    Mirror,
    Extend,
    /// "PC screen only".
    BuiltIn,
    /// "Second screen only".
    External,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Mirror, Mode::Extend, Mode::BuiltIn, Mode::External];

    fn flag(self) -> SET_DISPLAY_CONFIG_FLAGS {
        match self {
            Mode::Mirror => SDC_TOPOLOGY_CLONE,
            Mode::Extend => SDC_TOPOLOGY_EXTEND,
            Mode::BuiltIn => SDC_TOPOLOGY_INTERNAL,
            Mode::External => SDC_TOPOLOGY_EXTERNAL,
        }
    }

    fn from_topology(t: DISPLAYCONFIG_TOPOLOGY_ID) -> Option<Mode> {
        match t {
            DISPLAYCONFIG_TOPOLOGY_CLONE => Some(Mode::Mirror),
            DISPLAYCONFIG_TOPOLOGY_EXTEND => Some(Mode::Extend),
            DISPLAYCONFIG_TOPOLOGY_INTERNAL => Some(Mode::BuiltIn),
            DISPLAYCONFIG_TOPOLOGY_EXTERNAL => Some(Mode::External),
            _ => None,
        }
    }
}

/// What the display views show.
#[derive(Clone, Debug, Default)]
pub struct Displays {
    /// `None` = a layout that isn't one of the four (e.g. three screens arranged by hand).
    pub mode: Option<Mode>,
    /// Displays plugged in (active or not).
    pub count: u32,
    /// One of them is a laptop panel ("Built-in Display" vs "Main Display").
    pub internal: bool,
    /// HDR of the display under the panel, if it can do HDR.
    pub hdr: Option<Hdr>,
}

#[derive(Clone, Debug)]
pub struct Hdr {
    pub on: bool,
    pub name: String,
    adapter: LUID,
    id: u32,
    /// The Windows 11 24H2 HDR call (else the older "advanced colour" one).
    v2: bool,
}

impl Hdr {
    /// Sample data for the off-screen renders (no display behind it).
    #[cfg(aroot_dev)]
    pub fn sample(on: bool, name: &str) -> Hdr {
        Hdr { on, name: name.into(), adapter: LUID::default(), id: 0, v2: true }
    }
}

// Windows 11 24H2 (wingdi.h): GET_ADVANCED_COLOR_INFO_2 / SET_HDR_STATE; not in the metadata yet.
const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(15);
const SET_HDR_STATE: DISPLAYCONFIG_DEVICE_INFO_TYPE = DISPLAYCONFIG_DEVICE_INFO_TYPE(16);

#[repr(C)]
struct AdvancedColorInfo2 {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// Bit 4 = HDR supported, bit 5 = HDR switched on by the user.
    value: u32,
    color_encoding: i32,
    bits_per_channel: u32,
    active_mode: i32,
}

#[repr(C)]
struct SetHdrState {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    /// Bit 0 = enable HDR.
    value: u32,
}

fn header<T>(t: DISPLAYCONFIG_DEVICE_INFO_TYPE, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: t, size: std::mem::size_of::<T>() as u32, adapterId: adapter, id }
}

unsafe fn query(flags: QUERY_DISPLAY_CONFIG_FLAGS) -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>, DISPLAYCONFIG_TOPOLOGY_ID)> {
    // The layout can change between the two calls: retry a few times.
    for _ in 0..3 {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(flags, &mut np, &mut nm) != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        let mut topo = DISPLAYCONFIG_TOPOLOGY_ID(0);
        let t = (flags == QDC_DATABASE_CURRENT).then_some(&mut topo as *mut _);
        match QueryDisplayConfig(flags, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), t) {
            ERROR_SUCCESS => {
                paths.truncate(np as usize);
                modes.truncate(nm as usize);
                return Some((paths, modes, topo));
            }
            ERROR_INSUFFICIENT_BUFFER => continue,
            _ => return None,
        }
    }
    None
}

fn is_internal(t: DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY) -> bool {
    t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL || t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED || t == DISPLAYCONFIG_OUTPUT_TECHNOLOGY_UDI_EMBEDDED
}

unsafe fn target_name(adapter: LUID, id: u32, internal: bool) -> String {
    let mut n = DISPLAYCONFIG_TARGET_DEVICE_NAME { header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, adapter, id), ..Default::default() };
    let name = if DisplayConfigGetDeviceInfo(&mut n.header) == 0 { from_wide(&n.monitorFriendlyDeviceName) } else { String::new() };
    match (name.is_empty(), internal) {
        (false, _) => name,
        (true, true) => "Built-in Display".into(),
        (true, false) => "Display".into(),
    }
}

/// The layout of the displays that are on (`system::solo`).
pub(super) fn active_layout() -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    unsafe { query(QDC_ONLY_ACTIVE_PATHS) }.map(|(p, m, _)| (p, m))
}

/// A panel that is on: the display it shows (`\\.\DISPLAY1`), its device path and its name.
pub struct Panel {
    pub gdi: String,
    pub path: String,
    pub name: String,
}

/// Every panel that is on now (`system::topology`); mirrored ones share a display.
pub fn active_panels() -> Vec<Panel> {
    unsafe {
        let Some((paths, _, _)) = query(QDC_ONLY_ACTIVE_PATHS) else { return Vec::new() };
        let panel = |p: &DISPLAYCONFIG_PATH_INFO| {
            let (src, t) = (&p.sourceInfo, &p.targetInfo);
            let mut s = DISPLAYCONFIG_SOURCE_DEVICE_NAME { header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, src.adapterId, src.id), ..Default::default() };
            let mut n = DISPLAYCONFIG_TARGET_DEVICE_NAME { header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, t.adapterId, t.id), ..Default::default() };
            if DisplayConfigGetDeviceInfo(&mut s.header) != 0 || DisplayConfigGetDeviceInfo(&mut n.header) != 0 {
                return None;
            }
            // (A laptop's own panel has a part number for a name, or none.)
            let name = if is_internal(t.outputTechnology) { "Built-in Display".into() } else { from_wide(&n.monitorFriendlyDeviceName) };
            Some(Panel { gdi: from_wide(&s.viewGdiDeviceName), path: from_wide(&n.monitorDevicePath), name })
        };
        paths.iter().filter_map(panel).collect()
    }
}

/// HDR state of one target: (supported, on, v2 API).
unsafe fn hdr_info(adapter: LUID, id: u32) -> Option<(bool, bool, bool)> {
    let mut i2 = AdvancedColorInfo2 { header: header::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, adapter, id), value: 0, color_encoding: 0, bits_per_channel: 0, active_mode: 0 };
    if DisplayConfigGetDeviceInfo(&mut i2.header) == 0 {
        return Some((i2.value & (1 << 4) != 0, i2.value & (1 << 5) != 0, true));
    }
    // Before 24H2: bit 0 supported, bit 1 enabled, bit 3 forced off by policy.
    let mut i1 = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO { header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, adapter, id), ..Default::default() };
    if DisplayConfigGetDeviceInfo(&mut i1.header) != 0 {
        return None;
    }
    let v = i1.Anonymous.value;
    Some((v & 1 != 0 && v & (1 << 3) == 0, v & 2 != 0, false))
}

/// SDR white of monitor `mon` in scRGB units (1.0 = 80 nits) while Windows composes it in
/// advanced colour (HDR, or wide colour); `None` = a plain SDR display. Read-only and fast; Liquid
/// Glass asks when it starts capturing a monitor.
pub fn advanced_sdr_white(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<f32> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO, MONITORINFOEXW};
    unsafe {
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return None;
        }
        let (paths, _, _) = query(QDC_ONLY_ACTIVE_PATHS)?;
        for p in &paths {
            let (src, t) = (&p.sourceInfo, &p.targetInfo);
            let mut n = DISPLAYCONFIG_SOURCE_DEVICE_NAME { header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, src.adapterId, src.id), ..Default::default() };
            if DisplayConfigGetDeviceInfo(&mut n.header) != 0 || from_wide(&n.viewGdiDeviceName) != from_wide(&mi.szDevice) {
                continue;
            }
            if !advanced_on(t.adapterId, t.id) {
                continue;
            }
            let mut w = DISPLAYCONFIG_SDR_WHITE_LEVEL { header: header::<DISPLAYCONFIG_SDR_WHITE_LEVEL>(DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, t.adapterId, t.id), ..Default::default() };
            let level = if DisplayConfigGetDeviceInfo(&mut w.header) == 0 { w.SDRWhiteLevel } else { 0 };
            return Some(white_scale(level));
        }
        None
    }
}

/// `SDRWhiteLevel` (1000 = 80 nits) as a scRGB factor; unknown or absurd values count as 80 nits.
fn white_scale(level: u32) -> f32 {
    if (500..=10_000).contains(&level) {
        level as f32 / 1000.0
    } else {
        1.0
    }
}

/// Is this target composed in advanced colour now (active mode wide colour or HDR)?
unsafe fn advanced_on(adapter: LUID, id: u32) -> bool {
    let mut i2 = AdvancedColorInfo2 { header: header::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, adapter, id), value: 0, color_encoding: 0, bits_per_channel: 0, active_mode: 0 };
    if DisplayConfigGetDeviceInfo(&mut i2.header) == 0 {
        // 0 = SDR, 1 = wide colour, 2 = HDR.
        return i2.active_mode != 0;
    }
    hdr_info(adapter, id).is_some_and(|(_, on, _)| on)
}

/// Read the display layout (fast, read-only). `origin` = top-left of the monitor the panel is on
/// (its HDR state is the one shown).
pub fn displays_now(origin: (i32, i32)) -> Displays {
    let mut d = Displays::default();
    unsafe {
        if let Some((_, _, topo)) = query(QDC_DATABASE_CURRENT) {
            d.mode = Mode::from_topology(topo);
        }
        if let Some((paths, _, _)) = query(QDC_ALL_PATHS) {
            let mut seen: Vec<(LUID, u32)> = Vec::new();
            for p in paths.iter().filter(|p| p.targetInfo.targetAvailable.as_bool()) {
                let key = (p.targetInfo.adapterId, p.targetInfo.id);
                if !seen.contains(&key) {
                    seen.push(key);
                    d.internal |= is_internal(p.targetInfo.outputTechnology);
                }
            }
            d.count = seen.len() as u32;
        }
        if let Some((paths, modes, _)) = query(QDC_ONLY_ACTIVE_PATHS) {
            let pos = |p: &DISPLAYCONFIG_PATH_INFO| {
                let m = modes.get(p.sourceInfo.Anonymous.modeInfoIdx as usize)?;
                (m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).then(|| {
                    let o = m.Anonymous.sourceMode.position;
                    (o.x, o.y)
                })
            };
            // The panel's monitor first, then the primary (at 0,0); mirrored displays share a source.
            let mut order: Vec<&DISPLAYCONFIG_PATH_INFO> = paths.iter().filter(|p| pos(p) == Some(origin)).collect();
            order.extend(paths.iter().filter(|p| pos(p) == Some((0, 0))));
            for p in order {
                let t = &p.targetInfo;
                if let Some((true, on, v2)) = hdr_info(t.adapterId, t.id) {
                    d.hdr = Some(Hdr { on, name: target_name(t.adapterId, t.id, is_internal(t.outputTechnology)), adapter: t.adapterId, id: t.id, v2 });
                    break;
                }
            }
        }
    }
    d
}

/// Read the layout on the worker -> `Msg::Displays`.
pub fn displays_read(origin: (i32, i32)) {
    DISP.run(move || post(Res::Display(Msg::Displays(displays_now(origin)))));
}

/// Switch the display mode (Win+P) -> `Msg::ModeSet`.
pub fn mode_set(m: Mode, origin: (i32, i32)) {
    DISP.run(move || {
        let r = unsafe { SetDisplayConfig(None, None, SDC_APPLY | m.flag()) };
        if r != 0 {
            crate::util::log(&format!("display: SetDisplayConfig({m:?}) failed: {r}"));
        }
        post(Res::Display(Msg::ModeSet { ok: r == 0, d: displays_now(origin) }));
    });
}

/// Switch HDR of the display `h` was read from -> `Msg::HdrSet`.
pub fn hdr_set(h: &Hdr, on: bool, origin: (i32, i32)) {
    let (adapter, id, v2) = (h.adapter, h.id, h.v2);
    DISP.run(move || {
        let r = unsafe {
            if v2 {
                let s = SetHdrState { header: header::<SetHdrState>(SET_HDR_STATE, adapter, id), value: on as u32 };
                DisplayConfigSetDeviceInfo(&s.header)
            } else {
                let mut s = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE { header: header::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, adapter, id), ..Default::default() };
                s.Anonymous.value = on as u32;
                DisplayConfigSetDeviceInfo(&s.header)
            }
        };
        if r != 0 {
            crate::util::log(&format!("display: HDR switch failed: {r}"));
        }
        post(Res::Display(Msg::HdrSet { ok: r == 0, d: displays_now(origin) }));
    });
}

// ---------------------------------------------------------------- wireless displays

/// Miracast receivers in range: Wi-Fi Direct association endpoints offering the Miracast service.
/// (The Wi-Fi Direct half of `ProjectionManager.GetDeviceSelector()`; it only matches with the
/// association-endpoint kind, which a plain AQS watcher doesn't use.)
const MIRACAST_AQS: &str = "System.Devices.Aep.ProtocolId:=\"{0407d24e-53de-4c9a-9ba1-9ced54641188}\" AND System.Devices.WiFiDirect.Services:~=\"Miracast\" AND System.Devices.Aep.IsPresent:=System.StructuredQueryType.Boolean#True";

fn no_props() -> IIterable<HSTRING> {
    IIterable::from(Vec::<HSTRING>::new())
}

/// (device id, name) of the wireless displays found so far.
static SINKS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// Bumped by every `sinks_watch`: events of an older watcher are ignored.
static SINK_GEN: AtomicU32 = AtomicU32::new(0);
static SINK_READY: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// DISP worker only.
    static WATCHER: RefCell<Option<DevWatch>> = const { RefCell::new(None) };
}

fn sinks_publish() {
    let mut names: Vec<String> = SINKS.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, n)| n.clone()).filter(|n| !n.is_empty()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    post(Res::Display(Msg::Sinks(Some(names))));
}

/// Start (`true`) or stop the wireless-display watcher -> `Msg::Sinks` on every change.
pub fn sinks_watch(on: bool) {
    let gen = SINK_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    DISP.run(move || {
        drop(WATCHER.with(|w| w.borrow_mut().take()));
        SINK_READY.store(false, Ordering::Release);
        SINKS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if !on {
            return;
        }
        let w = match DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(MIRACAST_AQS), &no_props(), DeviceInformationKind::AssociationEndpoint) {
            Ok(w) => w,
            Err(e) => {
                crate::util::log(&format!("cast: device watcher failed: {e:?}"));
                post(Res::Display(Msg::Sinks(None)));
                return;
            }
        };
        let live = move || SINK_GEN.load(Ordering::Acquire) == gen;
        let watch = DevWatch::start(
            w,
            move |info| {
                if live() {
                    let id = info.Id().map(|s| s.to_string()).unwrap_or_default();
                    let name = info.Name().map(|s| s.to_string()).unwrap_or_default();
                    let mut l = SINKS.lock().unwrap_or_else(|e| e.into_inner());
                    l.retain(|x| x.0 != id);
                    l.push((id, name));
                    drop(l);
                    if SINK_READY.load(Ordering::Acquire) {
                        sinks_publish();
                    }
                }
            },
            |_| {},
            move |u| {
                if live() {
                    let id = u.Id().map(|s| s.to_string()).unwrap_or_default();
                    SINKS.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.0 != id);
                    if SINK_READY.load(Ordering::Acquire) {
                        sinks_publish();
                    }
                }
            },
            Some(Box::new(move || {
                if live() {
                    SINK_READY.store(true, Ordering::Release);
                    sinks_publish();
                }
            })),
        );
        match watch {
            Some(w) => WATCHER.with(|x| *x.borrow_mut() = Some(w)),
            None => post(Res::Display(Msg::Sinks(None))),
        }
    });
}

// ---------------------------------------------------------------- read-only probe (--cc-render)

/// What this PC has, read without changing anything (for `aroot --cc-render`).
#[cfg(aroot_dev)]
pub fn probe() -> String {
    let t = super::spawn_com("aroot-probe", false, || {
        let hex =|b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ");
        let mut log = String::new();
        let state = reg_read(NL_STATE);
        let settings = reg_read(NL_SETTINGS);
        log.push_str(&format!("night light state: {}\n  -> {:?}\n", state.as_deref().map(hex).unwrap_or_default(), state.as_deref().map(state_of)));
        log.push_str(&format!("night light settings: {}\n", settings.as_deref().map(hex).unwrap_or_default()));
        let n = night_read();
        log.push_str(&format!("night_read: {n:?} subtitle {:?}\n", n.as_ref().map(night_subtitle)));
        log.push_str(&format!("displays: {:?}\n", displays_now((0, 0))));
        let t0 = std::time::Instant::now();
        let r = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(MIRACAST_AQS), &no_props(), DeviceInformationKind::AssociationEndpoint);
        if let Err(e) = &r {
            log.push_str(&format!("miracast: FindAll failed: {e:?}\n"));
        }
        match wait!(r, 20000) {
            Some(list) => {
                for i in 0..list.Size().unwrap_or(0) {
                    if let Ok(d) = list.GetAt(i) {
                        log.push_str(&format!("  sink {:?} {:?}\n", d.Name().unwrap_or_default(), d.Id().unwrap_or_default()));
                    }
                }
                log.push_str(&format!("miracast: {} found in {} ms\n", list.Size().unwrap_or(0), t0.elapsed().as_millis()));
            }
            None => log.push_str("miracast: FindAll failed / timed out\n"),
        }
        log
    });
    t.ok().and_then(|t| t.join().ok()).unwrap_or_else(|| "display probe panicked\n".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdr_white_levels() {
        assert_eq!(white_scale(1000), 1.0);
        assert_eq!(white_scale(2500), 2.5);
        // Nothing known, or nonsense: 80 nits.
        assert_eq!(white_scale(0), 1.0);
        assert_eq!(white_scale(1_000_000), 1.0);
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    #[test]
    fn this_pcs_unwritten_state_is_off() {
        // Captured from this PC (Night light never switched): the bodyless `2a 2a` form.
        let raw = hex("43 42 01 00 0a 02 01 00 2a 2a 00 00 00");
        assert_eq!(state_of(&raw), Some((false, None)));
    }

    #[test]
    fn on_and_off_states() {
        let on = hex("43 42 01 00 0a 02 01 00 2a 06 95 c1 b2 ed 05 2a 2b 0e 15 43 42 01 00 10 00 d0 0a 02 c6 14 f7 c7 9f e5 80 ee e1 ea 01 00 00 00 00");
        let off = hex("43 42 01 00 0a 02 01 00 2a 06 97 c1 b2 ed 05 2a 2b 0e 13 43 42 01 00 d0 0a 02 c6 14 b3 bf e5 e8 80 ee e1 ea 01 00 00 00 00");
        let sched = hex("43 42 01 00 0a 02 01 00 2a 06 92 81 d2 a9 06 2a 2b 0e 10 43 42 01 00 c6 14 ea de bb cd a8 91 81 ed 01 00 00 00 00");
        assert_eq!(state_of(&on).map(|s| s.0), Some(true));
        assert_eq!(state_of(&off).map(|s| s.0), Some(false));
        assert_eq!(state_of(&sched).map(|s| s.0), Some(false));
        // The change time decodes to the sample's date (Oct 2019).
        assert_eq!(state_of(&on).unwrap().1, Some(1_571_594_389));
    }

    #[test]
    fn rejects_unknown_formats() {
        // Wrong length byte, a truncated value, an unknown marker.
        assert_eq!(state_of(&hex("43 42 01 00 0a 02 01 00 2a 06 95 c1 b2 ed 05 2a 2b 0e 14 43 42 01 00 10 00 d0 0a 02 c6 14 f7 c7 9f e5 80 ee e1 ea 01 00 00 00 00")), None);
        assert_eq!(state_of(&hex("43 42 01 00 0a 02 01 00 2a 06 95")), None);
        assert_eq!(state_of(&hex("43 42 01 00 0a 02 01 00 2a 06 95 c1 b2 ed 05 2a 2b 0e 15 43 42 01 00 11 00 d0 0a 02 c6 14 f7 c7 9f e5 80 ee e1 ea 01 00 00 00 00")), None);
        assert_eq!(state_of(&hex("43 42 02 00")), None);
    }

    #[test]
    fn built_state_round_trips_and_is_newer() {
        let now = UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000);
        for on in [true, false] {
            let b = build_state(on, Some(1_790_000_100), now);
            let (got, epoch) = state_of(&b).unwrap();
            assert_eq!(got, on);
            // Newer than the stored change time even if the clock is behind it.
            assert_eq!(epoch, Some(1_790_000_102));
            assert_eq!(b.len(), if on { 43 } else { 41 });
        }
        assert_eq!(state_of(&build_state(true, None, now)).unwrap().1, Some(1_790_000_000));
    }

    #[test]
    fn settings_from_this_pc_and_others() {
        // This PC: not scheduled, 21:00 - 7:00, sunset/sunrise empty.
        let raw = hex("43 42 01 00 0a 02 01 00 2a 06 86 90 aa d8 06 2a 2b 0e 15 43 42 01 00 ca 14 0e 15 00 ca 1e 0e 07 00 ca 32 00 ca 3c 00 00 00 00 00");
        let s = parse_blob(&raw).and_then(|b| b.body.and_then(parse_settings)).unwrap();
        assert_eq!(s, Schedule { active: false, sunset: true, start: (21, 0), end: (7, 0), kelvin: None });
        // Published sample: scheduled sunset-to-sunrise, 20:15 - 9:30, 2896 K (a0 2d = zigzag 5792).
        let raw = hex("43 42 01 00 0a 02 01 00 2a 06 c2 81 d2 a9 06 2a 2b 0e 1f 43 42 01 00 02 01 ca 14 0e 14 2e 0f 00 ca 1e 0e 09 2e 1e 00 cf 28 a0 2d ca 32 00 ca 3c 00 00 00 00 00");
        let s = parse_blob(&raw).and_then(|b| b.body.and_then(parse_settings)).unwrap();
        assert_eq!(s, Schedule { active: true, sunset: true, start: (20, 15), end: (9, 30), kelvin: Some(2896) });
        // Set hours.
        let s = parse_settings(&hex("00 02 01 c2 0a 00 ca 14 0e 15 00 ca 1e 0e 07 00 00 00 00 00")).unwrap();
        assert_eq!((s.active, s.sunset, s.start, s.end), (true, false, (21, 0), (7, 0)));
    }

    #[test]
    fn subtitles() {
        let sched = |active, sunset| Some(Schedule { active, sunset, start: (21, 0), end: (7, 0), kelvin: None });
        assert_eq!(night_subtitle(&NightLight { on: true, schedule: None }), "On");
        assert_eq!(night_subtitle(&NightLight { on: false, schedule: sched(false, false) }), "Off");
        assert_eq!(night_subtitle(&NightLight { on: false, schedule: sched(true, true) }), "Off until Sunset");
        assert_eq!(night_subtitle(&NightLight { on: true, schedule: sched(true, true) }), "On until Sunrise");
        assert!(night_subtitle(&NightLight { on: true, schedule: sched(true, false) }).starts_with("On until "));
    }
}
