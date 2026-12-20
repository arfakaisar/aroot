//! Performance numbers for the game stats panel (ADR-026): CPU and GPU load, CPU and GPU
//! temperature, the game's frame rate. Read once a second, only while the panel shows.
//!
//! Anti-cheat rules (vault: Game and Anti-cheat Safety): no driver, nothing injected, and no
//! handle to the game. Every number comes from a counter Windows keeps anyway:
//!
//! | value | source |
//! |---|---|
//! | CPU load | `GetSystemTimes` (idle / kernel / user times of the whole PC) |
//! | GPU load | PDH `\GPU Engine(*)\Utilization Percentage` (what Task Manager shows: per adapter, the busiest engine) |
//! | GPU temperature | `D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)` (WDDM 2.4+, what Task Manager shows) |
//! | CPU temperature | HWiNFO's shared memory when HWiNFO runs, else ACPI `\Thermal Zone Information(*)\Temperature` when it moves; otherwise none (never a made-up number) |
//! | FPS | ETW present events of the game's process id, rated by their time stamps; rendered frames from NVIDIA's PC Latency markers when the game writes them (`etw.rs`), with the one-time permission |
//!
//! Kernel drivers (WinRing0, LibreHardwareMonitor) are never used: they are on Microsoft's
//! vulnerable-driver blocklist and anti-cheats flag them.

pub mod etw;

use std::collections::HashMap;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Performance::*;
use windows::Win32::System::Threading::GetSystemTimes;

/// One reading (None = not available on this PC / not yet).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Percent, whole PC.
    pub cpu: Option<f32>,
    /// Percent, the game's adapter (else the busiest).
    pub gpu: Option<f32>,
    /// °C.
    pub cpu_temp: Option<f32>,
    pub gpu_temp: Option<f32>,
    pub fps: Fps,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fps {
    /// The game's frame rates over the newest second of its frames (and the 1% low).
    Rate(etw::Rates),
    /// The session runs, no present of the game seen yet (a game not using DXGI, a menu).
    #[default]
    Waiting,
    /// No permission for a trace session yet: the panel offers "Enable".
    NeedsPermission,
    /// Permission granted, but only after signing out and in again.
    AfterSignOut,
    /// No game process known, or the session could not start.
    Off,
}

/// Where the CPU temperature comes from (the panel's tooltip says so).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuTempSource {
    HwInfo,
    Acpi,
    None,
}

fn ft(f: FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// (idle, kernel, user) in 100 ns units.
fn system_times() -> Option<(u64, u64, u64)> {
    let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u)) }.ok()?;
    Some((ft(i), ft(k), ft(u)))
}

/// CPU load between two `system_times` readings (kernel time includes idle time).
pub fn cpu_load(a: (u64, u64, u64), b: (u64, u64, u64)) -> Option<f32> {
    let idle = b.0.checked_sub(a.0)?;
    let total = b.1.checked_sub(a.1)? + b.2.checked_sub(a.2)?;
    if total == 0 {
        return None;
    }
    Some((100.0 * (total.saturating_sub(idle)) as f64 / total as f64).clamp(0.0, 100.0) as f32)
}

/// An adapter's LUID (high, low).
pub type Luid = (u32, u32);

/// A PDH instance of `\GPU Engine(*)`: `pid_1234_luid_0x00000000_0x0000D1F2_phys_0_eng_3_engtype_3D`.
#[derive(Debug, PartialEq)]
pub struct EngineInstance {
    pub pid: u32,
    pub luid: (u32, u32),
    pub phys: u32,
    pub eng: u32,
}

pub fn parse_engine(name: &str) -> Option<EngineInstance> {
    let parts: Vec<&str> = name.split('_').collect();
    let at = |key: &str| parts.iter().position(|p| *p == key);
    let pid = parts.get(at("pid")? + 1)?.parse().ok()?;
    let l = at("luid")?;
    let hex = |s: &str| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok();
    let luid = (hex(parts.get(l + 1)?)?, hex(parts.get(l + 2)?)?);
    let phys = parts.get(at("phys")? + 1)?.parse().ok()?;
    let eng = parts.get(at("eng")? + 1)?.parse().ok()?;
    Some(EngineInstance { pid, luid, phys, eng })
}

/// Per adapter (LUID high, low): its load as Task Manager shows it, the busiest engine (each
/// engine's processes summed); and the adapters the game `pid` uses.
pub fn adapter_loads(items: &[(String, f64)], pid: u32) -> (HashMap<Luid, f32>, Vec<Luid>) {
    let mut engines: HashMap<((u32, u32), u32, u32), f64> = HashMap::new();
    let mut game = Vec::new();
    for (name, v) in items {
        let Some(e) = parse_engine(name) else { continue };
        *engines.entry((e.luid, e.phys, e.eng)).or_default() += *v;
        if pid != 0 && e.pid == pid && *v > 0.0 && !game.contains(&e.luid) {
            game.push(e.luid);
        }
    }
    let mut out: HashMap<(u32, u32), f32> = HashMap::new();
    for ((luid, _, _), v) in engines {
        let e = out.entry(luid).or_default();
        *e = e.max(v.min(100.0) as f32);
    }
    (out, game)
}

// ---------------------------------------------------------------- PDH

struct Pdh {
    query: PDH_HQUERY,
    gpu: Option<PDH_HCOUNTER>,
    zones: Option<PDH_HCOUNTER>,
}

impl Pdh {
    fn open() -> Option<Pdh> {
        unsafe {
            let mut q = PDH_HQUERY::default();
            if PdhOpenQueryW(PCWSTR::null(), 0, &mut q) != 0 {
                return None;
            }
            let add = |path: PCWSTR| {
                let mut c = PDH_HCOUNTER::default();
                (PdhAddEnglishCounterW(q, path, 0, &mut c) == 0).then_some(c)
            };
            let gpu = add(w!("\\GPU Engine(*)\\Utilization Percentage"));
            let zones = add(w!("\\Thermal Zone Information(*)\\Temperature"));
            let _ = PdhCollectQueryData(q);
            Some(Pdh { query: q, gpu, zones })
        }
    }

    /// Every instance of `c` as (name, value).
    fn items(&self, c: PDH_HCOUNTER) -> Vec<(String, f64)> {
        unsafe {
            let (mut size, mut count) = (0u32, 0u32);
            let r = PdhGetFormattedCounterArrayW(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), &mut size, &mut count, None);
            if r != PDH_MORE_DATA || size == 0 {
                return Vec::new();
            }
            // u64-aligned buffer: the items hold f64 values.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(c, PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000), &mut size, &mut count, Some(items)) != 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|i| i.FmtValue.CStatus == 0 || i.FmtValue.CStatus == 1)
                .map(|i| (i.szName.to_string().unwrap_or_default(), i.FmtValue.Anonymous.doubleValue))
                .collect()
        }
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        unsafe {
            let _ = PdhCloseQuery(self.query);
        }
    }
}

// ---------------------------------------------------------------- D3DKMT (GPU temperature)

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KmtAdapterInfo {
    h: u32,
    luid_low: u32,
    luid_high: i32,
    sources: u32,
    precise: i32,
}

#[repr(C)]
struct KmtEnumAdapters2 {
    count: u32,
    adapters: *mut KmtAdapterInfo,
}

#[repr(C)]
struct KmtQueryAdapterInfo {
    h: u32,
    kind: i32,
    data: *mut core::ffi::c_void,
    size: u32,
}

/// `D3DKMT_ADAPTER_PERFDATA` (d3dkmthk.h, WDDM 2.4).
#[repr(C)]
#[derive(Default)]
struct KmtAdapterPerfData {
    physical_adapter_index: u32,
    memory_frequency: u64,
    max_memory_frequency: u64,
    max_memory_frequency_oc: u64,
    memory_bandwidth: u64,
    pcie_bandwidth: u64,
    fan_rpm: u32,
    power: u32,
    /// Deci-°C.
    temperature: u32,
    power_state_override: u8,
}

const KMTQAITYPE_ADAPTERPERFDATA: i32 = 62;

type EnumAdapters2 = unsafe extern "system" fn(*mut KmtEnumAdapters2) -> i32;
type QueryAdapterInfo = unsafe extern "system" fn(*const KmtQueryAdapterInfo) -> i32;
type CloseAdapter = unsafe extern "system" fn(*const u32) -> i32;

/// The display adapters, open for their performance data (gdi32's D3DKMT calls, user mode).
struct Kmt {
    query: QueryAdapterInfo,
    close: CloseAdapter,
    adapters: Vec<KmtAdapterInfo>,
}

impl Kmt {
    fn open() -> Option<Kmt> {
        unsafe {
            let m = GetModuleHandleW(w!("gdi32.dll")).or_else(|_| LoadLibraryW(w!("gdi32.dll"))).ok()?;
            let e: EnumAdapters2 = std::mem::transmute(GetProcAddress(m, s!("D3DKMTEnumAdapters2"))?);
            let query: QueryAdapterInfo = std::mem::transmute(GetProcAddress(m, s!("D3DKMTQueryAdapterInfo"))?);
            let close: CloseAdapter = std::mem::transmute(GetProcAddress(m, s!("D3DKMTCloseAdapter"))?);
            let mut ea = KmtEnumAdapters2 { count: 0, adapters: std::ptr::null_mut() };
            if e(&mut ea) != 0 || ea.count == 0 {
                return None;
            }
            let mut v = vec![KmtAdapterInfo::default(); ea.count as usize];
            ea.adapters = v.as_mut_ptr();
            if e(&mut ea) != 0 {
                return None;
            }
            v.truncate(ea.count as usize);
            Some(Kmt { query, close, adapters: v })
        }
    }

    /// (LUID high, low) -> °C, for the adapters that report a temperature.
    fn temperatures(&self) -> Vec<((u32, u32), f32)> {
        let mut out = Vec::new();
        for a in &self.adapters {
            let mut d = KmtAdapterPerfData::default();
            let q = KmtQueryAdapterInfo { h: a.h, kind: KMTQAITYPE_ADAPTERPERFDATA, data: &mut d as *mut _ as *mut _, size: std::mem::size_of::<KmtAdapterPerfData>() as u32 };
            if unsafe { (self.query)(&q) } == 0 && d.temperature > 0 && d.temperature < 1500 {
                out.push(((a.luid_high as u32, a.luid_low), d.temperature as f32 / 10.0));
            }
        }
        out
    }
}

impl Drop for Kmt {
    fn drop(&mut self) {
        for a in &self.adapters {
            unsafe {
                let _ = (self.close)(&a.h);
            }
        }
    }
}

// ---------------------------------------------------------------- HWiNFO shared memory

/// CPU package temperature from HWiNFO's sensor shared memory, if HWiNFO runs with it on.
/// Read-only view of a section HWiNFO publishes for other apps; nothing of a game is involved.
pub fn hwinfo_cpu_temp() -> Option<f32> {
    unsafe {
        let h = OpenFileMappingW(FILE_MAP_READ.0, false, w!("Global\\HWiNFO_SENS_SM2")).ok()?;
        let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
        let out = (|| {
            let base = view.Value as *const u8;
            if base.is_null() {
                return None;
            }
            let rd = |o: usize| std::ptr::read_unaligned(base.add(o) as *const u32);
            // 'HWiS'
            if rd(0) != 0x5369_5748 {
                return None;
            }
            let (off, size, n) = (rd(32) as usize, rd(36) as usize, rd(40) as usize);
            if size < 292 || n > 4096 {
                return None;
            }
            let mut best: Option<f32> = None;
            for i in 0..n {
                let e = base.add(off + i * size);
                // tReading 1 = temperature.
                if std::ptr::read_unaligned(e as *const u32) != 1 {
                    continue;
                }
                let label = std::slice::from_raw_parts(e.add(12), 128);
                let label = String::from_utf8_lossy(&label[..label.iter().position(|&b| b == 0).unwrap_or(128)]).to_string();
                let v = std::ptr::read_unaligned(e.add(284) as *const f64) as f32;
                let l = label.to_lowercase();
                if (l.starts_with("cpu package") || l.contains("tctl/tdie") || l == "cpu (tctl/tdie)") && v > 0.0 && v < 125.0 {
                    return Some(v);
                }
                if l.starts_with("core max") && best.is_none() && v > 0.0 && v < 125.0 {
                    best = Some(v);
                }
            }
            best
        })();
        if !view.Value.is_null() {
            let _ = UnmapViewOfFile(view);
        }
        let _ = CloseHandle(h);
        out
    }
}

// ---------------------------------------------------------------- the meter

/// Everything the panel reads, open only while it shows (dropped = nothing left running).
pub struct Meter {
    times: Option<(u64, u64, u64)>,
    pdh: Option<Pdh>,
    kmt: Option<Kmt>,
    /// ACPI zones seen so far: they count as a CPU temperature only once they move (many
    /// laptops report a fixed value there).
    acpi: Option<(f32, bool)>,
    pub cpu_source: CpuTempSource,
    presents: Option<etw::Presents>,
    fps_state: Fps,
    /// (pid, fps) last asked for; samples since the permission was last looked at.
    want: (u32, bool),
    looks: u32,
    /// This meter's turn as the trace session's owner (`etw::claim`), and when its session
    /// last started.
    turn: u64,
    started: Option<std::time::Instant>,
}

impl Meter {
    /// Open the counters (and, with `fps`, the present trace for the game `pid`).
    pub fn new(pid: u32, fps: bool) -> Meter {
        // The newest meter owns the session from now on (an older panel's may still be ending).
        let turn = etw::claim(None).unwrap_or(0);
        let mut m = Meter { times: system_times(), pdh: Pdh::open(), kmt: Kmt::open(), acpi: None, cpu_source: CpuTempSource::None, presents: None, fps_state: Fps::Off, want: (0, false), looks: 0, turn, started: None };
        m.set_pid(pid, fps);
        m
    }

    /// The game's process id (from its window; never opened). 0 = none. `fps` = run the
    /// present trace when this sign-in may (never tried without the permission).
    pub fn set_pid(&mut self, pid: u32, fps: bool) {
        self.want = (pid, fps);
        if !fps || pid == 0 {
            self.presents = None;
            self.fps_state = Fps::Off;
            return;
        }
        if let Some(p) = &self.presents {
            if !p.ended() {
                p.set_pid(pid);
                return;
            }
            self.presents = None;
        }
        self.open(pid, None);
    }

    /// Start the trace for `pid`: on a new turn (`after` None), or as a retry only while no
    /// newer meter claimed the session since this one's turn.
    fn open(&mut self, pid: u32, after: Option<u64>) {
        match etw::permission() {
            etw::Permission::Granted => {
                let Some(turn) = etw::claim(after) else {
                    // A newer panel's meter has the session: this one is on its way out.
                    self.fps_state = Fps::Off;
                    return;
                };
                self.turn = turn;
                match etw::Presents::start(pid, turn) {
                    Ok(p) => {
                        self.presents = Some(p);
                        self.fps_state = Fps::Waiting;
                        self.started = Some(std::time::Instant::now());
                    }
                    Err(e) if e == ERROR_BUSY => self.fps_state = Fps::Off,
                    Err(e) => {
                        self.fps_state = if e == ERROR_ACCESS_DENIED { Fps::NeedsPermission } else { Fps::Off };
                        crate::util::log(&format!("perf: present trace not started: {}", e.0));
                    }
                }
            }
            etw::Permission::AfterSignOut => self.fps_state = Fps::AfterSignOut,
            etw::Permission::Missing => self.fps_state = Fps::NeedsPermission,
        }
    }

    /// One reading (call about once a second).
    pub fn sample(&mut self, pid: u32) -> Sample {
        // The session ended under us (stopped from outside, ETW's session limit): start it
        // again, at once the first time, then every 5 s while it keeps ending.
        if self.presents.as_ref().is_some_and(|p| p.ended()) {
            self.presents = None;
            self.fps_state = Fps::Waiting;
            let lived = self.started.map_or(std::time::Duration::MAX, |t| t.elapsed());
            let once = lived > std::time::Duration::from_secs(10);
            self.looks = if once { 4 } else { 0 };
            if once {
                crate::util::log("perf: the present trace ended; starting it again");
            }
        }
        // Waiting for the permission (granted meanwhile, or a new sign-in) or for a restart:
        // look every 5 s.
        if self.presents.is_none() && self.want.1 && self.want.0 != 0 && matches!(self.fps_state, Fps::NeedsPermission | Fps::AfterSignOut | Fps::Waiting) {
            self.looks += 1;
            if self.looks >= 5 {
                self.looks = 0;
                self.open(self.want.0, Some(self.turn));
            }
        }
        let t = system_times();
        let cpu = match (self.times, t) {
            (Some(a), Some(b)) => cpu_load(a, b),
            _ => None,
        };
        self.times = t;
        let mut gpu = None;
        let mut game_luid = None;
        let mut cpu_temp = None;
        if let Some(p) = &self.pdh {
            unsafe {
                let _ = PdhCollectQueryData(p.query);
            }
            if let Some(c) = p.gpu {
                let (loads, game) = adapter_loads(&p.items(c), pid);
                game_luid = game.iter().copied().max_by(|a, b| loads.get(a).unwrap_or(&0.0).total_cmp(loads.get(b).unwrap_or(&0.0)));
                gpu = match game_luid {
                    Some(l) => loads.get(&l).copied(),
                    None => loads.values().copied().reduce(f32::max),
                };
            }
            if let Some(c) = p.zones {
                let k = p.items(c).iter().map(|(_, v)| *v as f32).fold(0.0f32, f32::max);
                if k > 200.0 {
                    let c = k - 273.15;
                    self.acpi = Some(match self.acpi {
                        Some((v, moved)) => (c, moved || (v - c).abs() >= 0.5),
                        None => (c, false),
                    });
                }
            }
        }
        if let Some(v) = hwinfo_cpu_temp() {
            cpu_temp = Some(v);
            self.cpu_source = CpuTempSource::HwInfo;
        } else if let Some((v, true)) = self.acpi {
            cpu_temp = Some(v);
            self.cpu_source = CpuTempSource::Acpi;
        } else {
            self.cpu_source = CpuTempSource::None;
        }
        let gpu_temp = self.kmt.as_ref().and_then(|k| {
            let t = k.temperatures();
            match game_luid {
                Some(l) => t.iter().find(|(a, _)| *a == l).map(|x| x.1),
                None => None,
            }
            .or_else(|| t.iter().map(|x| x.1).reduce(f32::max))
        });
        let fps = match &self.presents {
            Some(p) => p.rates().map_or(Fps::Waiting, Fps::Rate),
            None => self.fps_state,
        };
        Sample { cpu, gpu, cpu_temp, gpu_temp, fps }
    }
}

/// `aroot --perf-probe [dir]`: what this PC reports, read twice a second apart (no game
/// needed; with a game in front its pid is used). Writes perf-probe.txt.
#[cfg(aroot_dev)]
pub fn probe(dir: &std::path::Path) -> String {
    let mut out = Vec::new();
    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let pid = crate::system::sysinfo::window_pid(fg);
    out.push(format!("foreground pid {pid} (class {})", crate::system::sysinfo::class_name(fg)));
    let kmt = Kmt::open();
    match &kmt {
        Some(k) => {
            out.push(format!("D3DKMT adapters: {}", k.adapters.len()));
            for a in &k.adapters {
                let mut d = KmtAdapterPerfData::default();
                let q = KmtQueryAdapterInfo { h: a.h, kind: KMTQAITYPE_ADAPTERPERFDATA, data: &mut d as *mut _ as *mut _, size: std::mem::size_of::<KmtAdapterPerfData>() as u32 };
                let r = unsafe { (k.query)(&q) };
                out.push(format!(
                    "  luid 0x{:08X}_0x{:08X}: perfdata status 0x{:08X} temperature {} (deci-C) fan {} rpm power {} (0.1%)",
                    a.luid_high as u32, a.luid_low, r as u32, d.temperature, d.fan_rpm, d.power
                ));
            }
        }
        None => out.push("D3DKMT: not available".into()),
    }
    drop(kmt);
    out.push(format!("HWiNFO shared memory CPU temperature: {:?}", hwinfo_cpu_temp()));
    out.push(format!("trace permission: {:?}", etw::permission()));
    let mut m = Meter::new(pid, true);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let a = m.sample(pid);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let mut b = m.sample(pid);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    b = Sample { fps: m.sample(pid).fps, ..b };
    out.push(format!("sample 1: {a:?}"));
    out.push(format!("sample 2: {b:?} (CPU temperature source {:?})", m.cpu_source));
    if let Some(p) = &m.pdh {
        if let Some(c) = p.zones {
            out.push(format!("ACPI thermal zones: {:?}", p.items(c).iter().map(|(n, v)| format!("{n}={:.1}C", v - 273.15)).collect::<Vec<_>>()));
        }
        if let Some(c) = p.gpu {
            let (loads, _) = adapter_loads(&p.items(c), pid);
            out.push(format!("GPU loads per adapter: {:?}", loads.iter().map(|((h, l), v)| format!("0x{h:08X}_0x{l:08X}={v:.1}%")).collect::<Vec<_>>()));
        }
    }
    drop(m);
    let text = out.join("\n");
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("perf-probe.txt"), &text);
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_instances_parse() {
        let e = parse_engine("pid_1234_luid_0x00000000_0x0000D1F2_phys_0_eng_3_engtype_3D").unwrap();
        assert_eq!(e, EngineInstance { pid: 1234, luid: (0, 0xD1F2), phys: 0, eng: 3 });
        assert!(parse_engine("_Total").is_none());
    }

    #[test]
    fn adapter_load_is_the_busiest_engine_summed_over_processes() {
        let items = vec![
            ("pid_10_luid_0x00000000_0x0000AAAA_phys_0_eng_0_engtype_3D".to_string(), 30.0),
            ("pid_20_luid_0x00000000_0x0000AAAA_phys_0_eng_0_engtype_3D".to_string(), 25.0),
            ("pid_20_luid_0x00000000_0x0000AAAA_phys_0_eng_1_engtype_Copy".to_string(), 70.0),
            ("pid_20_luid_0x00000000_0x0000BBBB_phys_0_eng_0_engtype_3D".to_string(), 5.0),
        ];
        let (loads, game) = adapter_loads(&items, 20);
        assert_eq!(loads[&(0, 0xAAAA)], 70.0);
        assert_eq!(loads[&(0, 0xBBBB)], 5.0);
        assert_eq!(game, vec![(0, 0xAAAA), (0, 0xBBBB)]);
    }

    #[test]
    fn cpu_load_from_system_times() {
        // 100 units passed, 25 of them idle (kernel includes idle).
        assert_eq!(cpu_load((0, 0, 0), (25, 60, 40)), Some(75.0));
        assert_eq!(cpu_load((5, 5, 5), (5, 5, 5)), None);
    }
}
