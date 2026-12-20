//! The game's frame rate from ETW present events (ADR-026), the way Intel PresentMon, NVIDIA
//! FrameView, AMD's overlay and the Xbox Game Bar measure it: a real-time trace session of
//! our own enables the `Microsoft-Windows-DXGI` provider, and every `Present` call of every
//! process arrives as an event carrying that process's id. We count the game's.
//!
//! Nothing touches the game: no handle, no injection, no hook. The events are written by
//! Windows' own DXGI code and handed to us by the kernel's ETW buffers.
//!
//! A real-time session needs an administrator or a member of the "Performance Log Users"
//! group (S-1-5-32-559). Aroot never runs elevated: `aroot --admin perf-users <sid>` adds the
//! user once (UAC), which counts from the next sign-in. The session runs only while the stats
//! panel shows; a session left by a crash is stopped by name before a new one starts.
//!
//! Rates come from the events' own time stamps, not from how many arrived since the last look:
//! ETW hands real-time buffers over in batches (the flush timer is a second), so counting
//! arrivals swung between 0, the real rate and twice it. The same session also listens to
//! NVIDIA's PC Latency markers (`PCLStatsEvent`, what Reflex games write; PresentMon reads
//! them too): their simulation starts are the frames the game really renders, so with frame
//! generation the panel can tell rendered frames from presented ones.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::Diagnostics::Etw::*;

/// Our session's name (one per user session is enough: a stale one is stopped first).
const SESSION: PCWSTR = w!("Aroot Frame Rate");

/// `Microsoft-Windows-DXGI`.
const DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
/// `Present_Start` and `PresentMultiplaneOverlay_Start`.
const PRESENT_START: u16 = 42;
const PRESENT_MPO_START: u16 = 55;

/// NVIDIA PC Latency stats (`PCLStatsTraceLoggingProvider`, Streamline's `sl_pcl.h`).
const PCL: GUID = GUID::from_u128(0x0D216F06_82A6_4D49_BC4F_8F38AE56EFAB);
/// `PCLStatsEvent` marker: the game starts simulating a frame (one per rendered frame).
const PCL_SIMULATION_START: u32 = 0;

/// Seconds of time stamps kept: the 1% low looks this far back.
const KEEP_SECS: i64 = 10;
/// Upper bound per list (10 s at 400 fps), whatever the time stamps say.
const KEEP_MAX: usize = 4096;
/// The rates average over this much of the newest events (seconds).
const WINDOW_SECS: f64 = 1.0;
/// Newest event older than this (s): the game stopped presenting (menu paused, minimized).
const STALE_SECS: f64 = 2.5;
/// A gap longer than this (s) is a pause, not a slow frame: kept out of the 1% low.
const PAUSE_SECS: f64 = 1.0;

/// What the callback writes to (lives as long as the session's thread).
struct Shared {
    pid: AtomicU32,
    /// QPC time stamps of the game's presents and of its rendered frames (PCL simulation
    /// starts), in arrival order: per-CPU buffers may arrive out of order, so readers sort.
    presents: Mutex<VecDeque<i64>>,
    sims: Mutex<VecDeque<i64>>,
    freq: i64,
}

impl Shared {
    fn clear(&self) {
        for l in [&self.presents, &self.sims] {
            if let Ok(mut q) = l.lock() {
                q.clear();
            }
        }
    }
}

fn keep(list: &Mutex<VecDeque<i64>>, ts: i64, freq: i64) {
    let Ok(mut q) = list.lock() else { return };
    q.push_back(ts);
    let oldest = ts - KEEP_SECS * freq;
    while q.len() > KEEP_MAX || q.front().is_some_and(|&t| t < oldest) {
        q.pop_front();
    }
}

fn sorted(list: &Mutex<VecDeque<i64>>) -> Vec<i64> {
    let mut v: Vec<i64> = list.lock().map(|q| q.iter().copied().collect()).unwrap_or_default();
    v.sort_unstable();
    v
}

/// Frames per second over the `window` (s) that ends at the newest time stamp: the intervals
/// between the frames in it, so a batch boundary can't add or drop a frame's worth.
pub fn rate(ts: &[i64], freq: i64, window: f64) -> Option<f32> {
    let end = *ts.last()?;
    let start = end - (window * freq as f64) as i64;
    let first = ts.partition_point(|&t| t < start);
    let n = ts.len() - first;
    let span = end - ts[first];
    (n >= 2 && span > 0).then(|| ((n - 1) as f64 * freq as f64 / span as f64) as f32)
}

/// The 1% low: the frame rate of the 99th-percentile frame time over every gap kept (pauses
/// longer than `PAUSE_SECS` left out). None until there are 100 frame times.
pub fn low_1pct(ts: &[i64], freq: i64) -> Option<f32> {
    let pause = (PAUSE_SECS * freq as f64) as i64;
    let mut gaps: Vec<i64> = ts.windows(2).map(|w| w[1] - w[0]).filter(|&d| d > 0 && d <= pause).collect();
    if gaps.len() < 100 {
        return None;
    }
    gaps.sort_unstable();
    let p99 = gaps[(gaps.len() * 99 / 100).min(gaps.len() - 1)];
    Some((freq as f64 / p99 as f64) as f32)
}

/// A TraceLogging event's name, from its schema (`EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL`):
/// a u16 size, extension bytes (high bit = another follows), then the name, NUL-terminated.
pub fn tl_event_name(schema: &[u8]) -> Option<&[u8]> {
    let mut p = 2;
    while *schema.get(p)? & 0x80 != 0 {
        p += 1;
    }
    let rest = schema.get(p + 1..)?;
    Some(&rest[..rest.iter().position(|&b| b == 0)?])
}

/// The marker of a `PCLStatsEvent` (or Reflex's older `ReflexStatsEvent`): `Marker` u32, `FrameID` u64.
unsafe fn pcl_marker(r: &EVENT_RECORD) -> Option<u32> {
    if r.UserData.is_null() || r.UserDataLength < 12 {
        return None;
    }
    let mut named = None;
    if !r.ExtendedData.is_null() {
        for i in 0..r.ExtendedDataCount as usize {
            let e = &*r.ExtendedData.add(i);
            if e.ExtType as u32 == EVENT_HEADER_EXT_TYPE_EVENT_SCHEMA_TL && e.DataPtr != 0 {
                let d = std::slice::from_raw_parts(e.DataPtr as *const u8, e.DataSize as usize);
                named = Some(tl_event_name(d).is_some_and(|n| n == b"PCLStatsEvent" || n == b"ReflexStatsEvent"));
                break;
            }
        }
    }
    // Without a schema, only that event carries exactly a u32 and a u64.
    if named.unwrap_or(r.UserDataLength == 12) {
        Some(std::ptr::read_unaligned(r.UserData as *const u32))
    } else {
        None
    }
}

/// The game's frame rates, from the time stamps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    /// Frames the game presented per second (generated frames included).
    pub shown: f32,
    /// Frames the game rendered itself per second (NVIDIA PC Latency markers), when it writes them.
    pub rendered: Option<f32>,
    /// The 1% low of the presented frames over the last `KEEP_SECS`.
    pub low: Option<f32>,
}

fn qpc() -> i64 {
    let mut t = 0i64;
    unsafe {
        let _ = windows::Win32::System::Performance::QueryPerformanceCounter(&mut t);
    }
    t
}

pub struct Presents {
    shared: Arc<Shared>,
    /// Its turn as the session's owner (`claim`).
    turn: u64,
    thread: Option<std::thread::JoinHandle<()>>,
    stopped: Arc<AtomicBool>,
}

/// Who owns the session. There is one per sign-in (by name), and an old panel's meter may still
/// be winding down while a new one starts (a scale change): each meter claims a turn, a session
/// starts only for the newest turn, and only the newest turn may stop it. An older one never
/// stops or restarts a newer one's session.
static OWNER: Mutex<u64> = Mutex::new(0);

fn owner() -> std::sync::MutexGuard<'static, u64> {
    OWNER.lock().unwrap_or_else(|e| e.into_inner())
}

/// A new turn for the session. `after` = only if no other turn was claimed since that one (a
/// restart or a later try); None = take it whatever came before (a new panel, a new game).
pub fn claim(after: Option<u64>) -> Option<u64> {
    let mut o = owner();
    if after.is_some_and(|t| t != *o) {
        return None;
    }
    *o += 1;
    Some(*o)
}

/// `EVENT_TRACE_PROPERTIES` with room for the session name after it.
#[repr(C)]
struct Props {
    p: EVENT_TRACE_PROPERTIES,
    name: [u16; 64],
}

fn props() -> Props {
    let mut b: Props = unsafe { std::mem::zeroed() };
    b.p.Wnode.BufferSize = std::mem::size_of::<Props>() as u32;
    b.p.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
    // QueryPerformanceCounter time stamps.
    b.p.Wnode.ClientContext = 1;
    b.p.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
    b.p.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
    // Small buffers, flushed every second: a few hundred tiny events a second at most.
    b.p.BufferSize = 16;
    b.p.MinimumBuffers = 4;
    b.p.MaximumBuffers = 16;
    b.p.FlushTimer = 1;
    b
}

/// Stop a session of ours left by a crash (no error when there is none).
pub fn stop_stale() {
    let mut p = props();
    unsafe {
        let _ = ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, SESSION, &mut p.p, EVENT_TRACE_CONTROL_STOP);
    }
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let Some(r) = rec.as_ref() else { return };
    let Some(sh) = (r.UserContext as *const Shared).as_ref() else { return };
    if r.EventHeader.ProcessId != sh.pid.load(Ordering::Relaxed) {
        return;
    }
    let ts = r.EventHeader.TimeStamp;
    if r.EventHeader.ProviderId == DXGI {
        let id = r.EventHeader.EventDescriptor.Id;
        if id == PRESENT_START || id == PRESENT_MPO_START {
            keep(&sh.presents, ts, sh.freq);
        }
    } else if r.EventHeader.ProviderId == PCL && pcl_marker(r) == Some(PCL_SIMULATION_START) {
        keep(&sh.sims, ts, sh.freq);
    }
}

impl Presents {
    /// Start the session for the game `pid` on the `turn` from `claim`. `Err(ERROR_ACCESS_DENIED)`
    /// = no permission yet; `Err(ERROR_BUSY)` = a newer turn was claimed meanwhile.
    pub fn start(pid: u32, turn: u64) -> std::result::Result<Presents, WIN32_ERROR> {
        let o = owner();
        if *o != turn {
            return Err(ERROR_BUSY);
        }
        // Whatever ran under our name (an older turn's session, a crash's) ends here.
        stop_stale();
        let mut p = props();
        let mut control = CONTROLTRACE_HANDLE::default();
        let r = unsafe { StartTraceW(&mut control, SESSION, &mut p.p) };
        if r != ERROR_SUCCESS {
            return Err(r);
        }
        let r = unsafe { EnableTraceEx2(control, &DXGI, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, 0, 0, 0, None) };
        if r != ERROR_SUCCESS {
            stop_stale();
            return Err(r);
        }
        // Rendered frames, from games that write PC Latency markers (Reflex). Optional: a
        // failure only leaves the rendered rate out.
        let r = unsafe { EnableTraceEx2(control, &PCL, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_VERBOSE as u8, u64::MAX, 0, 0, None) };
        if r != ERROR_SUCCESS {
            crate::util::log(&format!("perf: PC Latency provider not enabled: {}", r.0));
        }
        let mut freq = 0i64;
        unsafe {
            let _ = windows::Win32::System::Performance::QueryPerformanceFrequency(&mut freq);
        }
        let shared = Arc::new(Shared { pid: AtomicU32::new(pid), presents: Mutex::new(VecDeque::new()), sims: Mutex::new(VecDeque::new()), freq: freq.max(1) });
        let stopped = Arc::new(AtomicBool::new(false));
        let ctx = Arc::clone(&shared);
        let done = Arc::clone(&stopped);
        let thread = std::thread::Builder::new()
            .name("aroot-presents".into())
            .spawn(move || unsafe {
                let mut name: Vec<u16> = SESSION.as_wide().to_vec();
                name.push(0);
                let mut lf = EVENT_TRACE_LOGFILEW { LoggerName: PWSTR(name.as_mut_ptr()), ..Default::default() };
                lf.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
                lf.Anonymous2.EventRecordCallback = Some(on_event);
                lf.Context = Arc::as_ptr(&ctx) as *mut _;
                let h = OpenTraceW(&mut lf);
                if h.Value != u64::MAX {
                    // Blocks until the session stops.
                    let _ = ProcessTrace(&[h], None, None);
                    let _ = CloseTrace(h);
                }
                done.store(true, Ordering::Relaxed);
                drop(ctx);
            })
            .map_err(|_| {
                stop_stale();
                ERROR_NOT_ENOUGH_MEMORY
            })?;
        drop(o);
        Ok(Presents { shared, turn, thread: Some(thread), stopped })
    }

    pub fn set_pid(&self, pid: u32) {
        if self.shared.pid.swap(pid, Ordering::Relaxed) != pid {
            self.shared.clear();
        }
    }

    /// The rates over the newest second of events. None while the game presents nothing (or
    /// stopped a while ago: a paused menu, a minimized game).
    pub fn rates(&self) -> Option<Rates> {
        let f = self.shared.freq;
        let fresh = |ts: &[i64]| ts.last().is_some_and(|&t| ((qpc() - t) as f64) < STALE_SECS * f as f64);
        let presents = sorted(&self.shared.presents);
        if !fresh(&presents) {
            return None;
        }
        let sims = sorted(&self.shared.sims);
        Some(Rates { shown: rate(&presents, f, WINDOW_SECS)?, rendered: if fresh(&sims) { rate(&sims, f, WINDOW_SECS) } else { None }, low: low_1pct(&presents, f) })
    }

    /// The session ended on its own (stopped from outside).
    pub fn ended(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

impl Drop for Presents {
    fn drop(&mut self) {
        // Stopped by name, and only while this is the newest turn: a session handle of one that
        // ended may be reused by the next one, and a newer turn's session is never ours to stop.
        // A newer turn stopped this one as it started.
        let mine = {
            let o = owner();
            let mine = *o == self.turn;
            if mine {
                stop_stale();
            }
            mine
        };
        // ProcessTrace returns once the session's last buffer is delivered (≤ 1 s flush). Not
        // ours any more: the thread ends by itself (it holds what it needs).
        if let Some(t) = self.thread.take() {
            if mine || t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

// ---------------------------------------------------------------- permission

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// This sign-in may start a session (administrator token or Performance Log Users).
    Granted,
    /// The account is in Performance Log Users, but this sign-in's token is older.
    AfterSignOut,
    Missing,
}

fn perf_users_sid() -> Option<Vec<u8>> {
    let mut sid = vec![0u8; 68];
    let mut n = sid.len() as u32;
    unsafe { CreateWellKnownSid(WinBuiltinPerfLoggingUsersSid, None, Some(PSID(sid.as_mut_ptr() as *mut _)), &mut n) }.ok()?;
    sid.truncate(n as usize);
    Some(sid)
}

/// The local name of BUILTIN\Performance Log Users (localized).
pub fn perf_users_group() -> Option<String> {
    let mut sid = perf_users_sid()?;
    let mut name = [0u16; 256];
    let mut dom = [0u16; 256];
    let (mut nl, mut dl) = (name.len() as u32, dom.len() as u32);
    let mut use_ = SID_NAME_USE::default();
    unsafe { LookupAccountSidW(PCWSTR::null(), PSID(sid.as_mut_ptr() as *mut _), Some(PWSTR(name.as_mut_ptr())), &mut nl, Some(PWSTR(dom.as_mut_ptr())), &mut dl, &mut use_) }.ok()?;
    Some(crate::util::from_wide(&name)).filter(|s| !s.is_empty())
}

/// The signed-in user's SID as a string ("S-1-5-21-…").
pub fn user_sid() -> Option<String> {
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).ok()?;
        let mut buf = vec![0u8; 256];
        let mut n = 0u32;
        let ok = GetTokenInformation(tok, TokenUser, Some(buf.as_mut_ptr() as *mut _), buf.len() as u32, &mut n).is_ok();
        let _ = CloseHandle(tok);
        if !ok {
            return None;
        }
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut s).ok()?;
        let out = s.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
        out
    }
}

/// May this sign-in start the present trace?
pub fn permission() -> Permission {
    let Some(mut sid) = perf_users_sid() else { return Permission::Missing };
    let mut member = BOOL(0);
    let in_token = unsafe { CheckTokenMembership(None, PSID(sid.as_mut_ptr() as *mut _), &mut member) }.is_ok() && member.as_bool();
    let mut admins = vec![0u8; 68];
    let mut n = admins.len() as u32;
    let mut is_admin = BOOL(0);
    let admin = unsafe { CreateWellKnownSid(WinBuiltinAdministratorsSid, None, Some(PSID(admins.as_mut_ptr() as *mut _)), &mut n) }.is_ok()
        && unsafe { CheckTokenMembership(None, PSID(admins.as_mut_ptr() as *mut _), &mut is_admin) }.is_ok()
        && is_admin.as_bool();
    if in_token || admin {
        return Permission::Granted;
    }
    if user_in_group() {
        Permission::AfterSignOut
    } else {
        Permission::Missing
    }
}

/// The user's account is listed in Performance Log Users (whatever this sign-in's token says).
fn user_in_group() -> bool {
    use windows::Win32::NetworkManagement::NetManagement::*;
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    let (Some(group), Some(me)) = (perf_users_group(), user_sid()) else { return false };
    let mut found = false;
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let (mut read, mut total) = (0u32, 0u32);
        let g = crate::util::wide(&group);
        if NetLocalGroupGetMembers(PCWSTR::null(), PCWSTR(g.as_ptr()), 0, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, None) == 0 && !buf.is_null() {
            for m in std::slice::from_raw_parts(buf as *const LOCALGROUP_MEMBERS_INFO_0, read as usize) {
                let mut s = PWSTR::null();
                if ConvertSidToStringSidW(m.lgrmi0_sid, &mut s).is_ok() {
                    found |= s.to_string().is_ok_and(|x| x.eq_ignore_ascii_case(&me));
                    let _ = LocalFree(Some(HLOCAL(s.0 as *mut _)));
                }
            }
        }
        if !buf.is_null() {
            NetApiBufferFree(Some(buf as *const _));
        }
    }
    found
}

/// The elevated side (`aroot --admin perf-users <sid>`): add that account to Performance Log
/// Users. Already a member counts as done.
pub fn add_to_group(sid: &str) -> std::result::Result<(), String> {
    use windows::Win32::NetworkManagement::NetManagement::*;
    use windows::Win32::Security::Authorization::ConvertStringSidToSidW;
    let group = perf_users_group().ok_or("no Performance Log Users group")?;
    unsafe {
        let mut p = PSID::default();
        ConvertStringSidToSidW(&HSTRING::from(sid), &mut p).map_err(|e| format!("bad SID: {e}"))?;
        let m = LOCALGROUP_MEMBERS_INFO_0 { lgrmi0_sid: p };
        let g = crate::util::wide(&group);
        let r = NetLocalGroupAddMembers(PCWSTR::null(), PCWSTR(g.as_ptr()), 0, &m as *const _ as *const u8, 1);
        let _ = LocalFree(Some(HLOCAL(p.0)));
        // 1378 = ERROR_MEMBER_IN_ALIAS.
        if r == 0 || r == 1378 {
            Ok(())
        } else {
            Err(format!("NetLocalGroupAddMembers: {r}"))
        }
    }
}

/// A user account SID: a local or domain account ("S-1-5-21-a-b-c-rid") or a Microsoft Entra
/// account ("S-1-12-1-a-b-c-d"). The only form `perf-users` and `--for` take.
pub fn valid_user_sid(s: &str) -> bool {
    let p: Vec<&str> = s.split('-').collect();
    let num = |x: &&str| !x.is_empty() && x.len() <= 10 && x.bytes().all(|b| b.is_ascii_digit()) && x.parse::<u32>().is_ok();
    if p.len() < 5 || p[0] != "S" || p[1] != "1" || !p[4..].iter().all(num) {
        return false;
    }
    match (p[2], p[3]) {
        ("5", "21") => p.len() <= 9,
        ("12", "1") => p.len() == 8,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Time stamps every `ms` milliseconds (QPC at 10 MHz), `n` of them.
    fn every(ms: f64, n: usize) -> Vec<i64> {
        (0..n).map(|i| (i as f64 * ms * 10_000.0) as i64).collect()
    }

    #[test]
    fn rate_comes_from_time_stamps_not_arrivals() {
        let f = 10_000_000;
        // 72 fps for 3 s: about 72 whatever batch the last second arrived in.
        let ts = every(1000.0 / 72.0, 216);
        let r = rate(&ts, f, 1.0).unwrap();
        assert!((r - 72.0).abs() < 0.5, "{r}");
        // Half a second of events: still the rate, not half of it.
        let r = rate(&ts[..36], f, 1.0).unwrap();
        assert!((r - 72.0).abs() < 0.5, "{r}");
        assert_eq!(rate(&ts[..1], f, 1.0), None);
        assert_eq!(rate(&[], f, 1.0), None);
    }

    #[test]
    fn one_percent_low_is_the_99th_percentile_frame_time() {
        let f = 10_000_000;
        // 500 frames at 10 ms, 10 of them at 25 ms: 2% slow frames, so the 1% low is 40 fps.
        let mut ts = vec![0i64];
        for i in 0..510 {
            let ms = if i % 51 == 0 { 25.0 } else { 10.0 };
            ts.push(ts.last().unwrap() + (ms * 10_000.0) as i64);
        }
        let low = low_1pct(&ts, f).unwrap();
        assert!((low - 40.0).abs() < 0.5, "{low}");
        // A pause (alt-tab) is not a slow frame.
        let mut paused = every(10.0, 300);
        let last = *paused.last().unwrap();
        paused.extend(every(10.0, 300).iter().map(|t| t + last + 50_000_000));
        let low = low_1pct(&paused, f).unwrap();
        assert!((low - 100.0).abs() < 0.5, "{low}");
        assert_eq!(low_1pct(&every(10.0, 50), f), None);
    }

    #[test]
    fn tracelogging_names_parse() {
        // size, one extension byte with the high bit (and the one after it), then the name.
        let schema = [0x20, 0x00, 0x81, 0x00, b'P', b'C', b'L', b'S', b't', b'a', b't', b's', b'E', b'v', b'e', b'n', b't', 0, 0x08, 0x00];
        assert_eq!(tl_event_name(&schema), Some(&b"PCLStatsEvent"[..]));
        let plain = [0x10, 0x00, 0x00, b'X', 0];
        assert_eq!(tl_event_name(&plain), Some(&b"X"[..]));
        assert_eq!(tl_event_name(&[0x10, 0x00, 0x80]), None);
    }

    #[test]
    fn only_user_sids_pass() {
        assert!(valid_user_sid("S-1-5-21-1004336348-1177238915-682003330-1001"));
        assert!(!valid_user_sid("S-1-5-32-544"));
        assert!(!valid_user_sid("S-1-5-21-1 & calc"));
        assert!(!valid_user_sid("S-1-5-21-"));
        assert!(!valid_user_sid(""));
        assert!(valid_user_sid("S-1-12-1-1234567890-1234567890-1234567890-123456789"));
        assert!(!valid_user_sid("S-1-12-1-1-2-3"));
        assert!(!valid_user_sid("S-1-5-21-1-2-3-99999999999"));
        assert!(!valid_user_sid("S-1-5-21-1-2-3-1001_Classes"));
    }
}
