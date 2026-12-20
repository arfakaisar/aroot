//! "Optimize Windows" (ADR-023, vault: Windows Tuning): a short, fixed list of conservative
//! Windows settings that make Windows lighter under Aroot. Each one is a handful of registry
//! values; nothing else (no services stopped now, no files, no scheduled tasks, nothing that
//! touches games: Game Mode, Xbox services, SysMain and Prefetch are left alone on purpose).
//!
//! Scope: **user** tweaks write HKCU only and apply in Aroot's own process; **machine** tweaks
//! write HKLM and need an administrator: Settings runs `aroot --tune apply <ids>` (or
//! `--tune restore <ids>`) once, elevated, on a worker. Ids are checked against the catalog
//! before anything is written.
//!
//! Exact restore: before the first write of a tweak, every value it touches is saved as it is
//! (present with its type and data, or missing) to `%APPDATA%\aroot\tune-backup.json`, with the
//! keys that did not exist yet. Restore writes each value back (deletes it when it was missing),
//! removes the keys Aroot created when they are empty again, and drops the tweak from the backup.
//! A backup that can't be read is never overwritten. `--tune restore`, `--restore-shell` and the
//! uninstaller restore; machine values are kept (and reported) when the restoring process is not
//! elevated.
//!
//! The elevated run gets the user's account and Aroot folder (`--for`, `admin::for_user`): when
//! UAC ran it as another account, HKCU means the user's hive and the backup is the user's file,
//! and a restore writes only values the catalog lists for that tweak.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;

use crate::system::backup;
use crate::system::reg::{self, Data, Entry};
use crate::util::log;

/// Who a tweak is for, and so who may write it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// HKCU: this user, no administrator.
    User,
    /// HKLM: the whole PC, written by one elevated `aroot --tune` run.
    Machine,
}

/// When Windows notices the change.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum After {
    Now,
    SignOut,
    Restart,
}

impl After {
    pub fn text(self) -> &'static str {
        match self {
            After::Now => "",
            After::SignOut => "Sign out to finish.",
            After::Restart => "Restart to finish.",
        }
    }
}

/// One DWORD a tweak sets. `key` starts with `HKCU\` or `HKLM\`.
#[derive(Debug)]
pub struct Val {
    pub key: &'static str,
    pub name: &'static str,
    pub on: u32,
}

#[derive(Debug)]
pub struct Tweak {
    pub id: &'static str,
    pub title: &'static str,
    /// One line: what it does, in the words Settings shows.
    pub about: &'static str,
    /// What to expect (or what stops working).
    pub effect: &'static str,
    pub scope: Scope,
    pub after: After,
    /// Windows Insider builds need optional diagnostic data: refused there.
    pub not_on_insider: bool,
    pub vals: &'static [Val],
}

const CDM: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\ContentDeliveryManager";
const ADV: &str = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";

const fn v(key: &'static str, name: &'static str, on: u32) -> Val {
    Val { key, name, on }
}

/// The catalog, in the order Settings lists it. Values are never shared between tweaks (tested).
pub static CATALOG: &[Tweak] = &[
    // ------------------------------------------------------------ this user (HKCU)
    Tweak {
        id: "tips",
        title: "Tips, suggestions and ads",
        about: "No suggested apps, tips, setup nags or lock screen fun facts.",
        effect: "Fewer pop-ups and less content downloaded in the background.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[
            v(CDM, "SubscribedContent-338387Enabled", 0),
            v(CDM, "SubscribedContent-338388Enabled", 0),
            v(CDM, "SubscribedContent-338389Enabled", 0),
            v(CDM, "SubscribedContent-338393Enabled", 0),
            v(CDM, "SubscribedContent-353694Enabled", 0),
            v(CDM, "SubscribedContent-353696Enabled", 0),
            v(CDM, "SubscribedContent-310093Enabled", 0),
            v(CDM, "SystemPaneSuggestionsEnabled", 0),
            v(CDM, "SoftLandingEnabled", 0),
            v(CDM, "RotatingLockScreenOverlayEnabled", 0),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\UserProfileEngagement", "ScoobeSystemSettingEnabled", 0),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings\\Windows.SystemToast.Suggested", "Enabled", 0),
        ],
    },
    Tweak {
        id: "autoinstall",
        title: "Automatic app installs",
        about: "Windows stops installing promoted apps and games by itself.",
        effect: "Apps already installed stay; uninstall them in Apps.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[v(CDM, "SilentInstalledAppsEnabled", 0), v(CDM, "PreInstalledAppsEnabled", 0), v(CDM, "OemPreInstalledAppsEnabled", 0)],
    },
    Tweak {
        id: "startrec",
        title: "Recommendations in Start",
        about: "No tips, new apps or account offers in Start.",
        effect: "Recent files in Start are left as they are.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[v(ADV, "Start_IrisRecommendations", 0), v(ADV, "Start_AccountNotifications", 0)],
    },
    Tweak {
        id: "websearch",
        title: "Web results in Windows Search",
        about: "Windows Search looks on this PC only, not on Bing.",
        effect: "Newer Windows builds may ignore it; the administrator setting below always works.",
        scope: Scope::User,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Search", "BingSearchEnabled", 0)],
    },
    Tweak {
        id: "background",
        title: "Store apps in the background",
        about: "Closed Store apps stop running; some alerts may be late.",
        effect: "Saves memory and battery. Live tiles, alarms and some Store apps’ notifications may arrive late.",
        scope: Scope::User,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\BackgroundAccessApplications", "GlobalUserDisabled", 1),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Search", "BackgroundAppGlobalToggle", 0),
        ],
    },
    Tweak {
        id: "adid",
        title: "Advertising ID",
        about: "Apps can’t use this PC’s ID for personalised ads.",
        effect: "Ads stay, but less personal.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\AdvertisingInfo", "Enabled", 0)],
    },
    Tweak {
        id: "tailored",
        title: "Tailored experiences",
        about: "No offers tailored from your diagnostic data.",
        effect: "No visible change besides fewer offers.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Privacy", "TailoredExperiencesWithDiagnosticDataEnabled", 0)],
    },
    Tweak {
        id: "gamedvr",
        title: "Background game recording",
        about: "No background recording in games; Game Bar capture off.",
        effect: "Smoother games on slower PCs. Game Bar captures (Win+Alt+R) stop until you turn it back on.",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[
            v("HKCU\\System\\GameConfigStore", "GameDVR_Enabled", 0),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR", "AppCaptureEnabled", 0),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\GameDVR", "HistoricalCaptureEnabled", 0),
        ],
    },
    Tweak {
        id: "startdelay",
        title: "Startup delay",
        about: "Login items open without the 10-second pause (SSD only).",
        effect: "A ready desktop sooner on an SSD; keep it off on a hard disk.",
        scope: Scope::User,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize", "StartupDelayInMSec", 0),
            v("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Serialize", "WaitForIdleState", 0),
        ],
    },
    // ------------------------------------------------------------ this PC (HKLM, administrator)
    Tweak {
        id: "widgets",
        title: "Windows Widgets",
        about: "Widgets board and news feed off; Aroot has its own.",
        effect: "Its WebView processes no longer start.",
        scope: Scope::Machine,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Dsh", "AllowNewsAndInterests", 0)],
    },
    Tweak {
        id: "searchweb",
        title: "Web search in Windows",
        about: "Nothing typed in Search or Start goes to Bing.",
        effect: "Search results come from this PC only.",
        scope: Scope::Machine,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[
            v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Explorer", "DisableSearchBoxSuggestions", 1),
            v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "DisableWebSearch", 1),
            v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "ConnectedSearchUseWeb", 0),
        ],
    },
    Tweak {
        id: "searchui",
        title: "Windows Search panel",
        about: "Spotlight replaces it; indexing keeps running.",
        effect: "The index keeps running (Spotlight reads it). File Explorer’s search box may go too.",
        scope: Scope::Machine,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\Windows Search", "DisableSearch", 1)],
    },
    Tweak {
        id: "telemetry",
        title: "Diagnostic data: required only",
        about: "Required data only, the lowest level Home allows.",
        effect: "Settings then says some settings are managed by your organisation.",
        scope: Scope::Machine,
        after: After::Restart,
        not_on_insider: true,
        vals: &[v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DataCollection", "AllowTelemetry", 1)],
    },
    Tweak {
        id: "diagtrack",
        title: "Telemetry service",
        about: "The DiagTrack service no longer starts.",
        effect: "Less background disk and network use. Feedback Hub can’t send diagnostics.",
        scope: Scope::Machine,
        after: After::Restart,
        not_on_insider: true,
        vals: &[v("HKLM\\SYSTEM\\CurrentControlSet\\Services\\DiagTrack", "Start", 4)],
    },
    Tweak {
        id: "doupload",
        title: "Update sharing with other PCs",
        about: "Updates never upload to other PCs.",
        effect: "No upload bandwidth spent on updates; downloads from the internet only.",
        scope: Scope::Machine,
        after: After::Restart,
        not_on_insider: false,
        vals: &[v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\DeliveryOptimization", "DODownloadMode", 0)],
    },
    Tweak {
        id: "activity",
        title: "Activity history",
        about: "No history of apps, files and sites is kept or sent.",
        effect: "Nothing Aroot uses depends on it.",
        scope: Scope::Machine,
        after: After::SignOut,
        not_on_insider: false,
        vals: &[
            v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System", "PublishUserActivities", 0),
            v("HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\System", "UploadUserActivities", 0),
        ],
    },
];

pub fn catalog() -> &'static [Tweak] {
    CATALOG
}

pub fn find(id: &str) -> Option<&'static Tweak> {
    CATALOG.iter().find(|t| t.id.eq_ignore_ascii_case(id.trim()))
}

/// The tweaks `ids` name (each once, catalog order). Any id not in the catalog, or none at
/// all, is an error and nothing is chosen.
pub fn validate<S: AsRef<str>>(ids: &[S]) -> std::result::Result<Vec<&'static Tweak>, String> {
    if ids.is_empty() {
        return Err("no tweak named".into());
    }
    let mut bad = Vec::new();
    for id in ids {
        let id = id.as_ref();
        if find(id).is_none() {
            bad.push(id.chars().take(40).collect::<String>());
        }
    }
    if !bad.is_empty() {
        return Err(format!("unknown tweak {}; ids: {}", bad.join(", "), CATALOG.iter().map(|t| t.id).collect::<Vec<_>>().join(" ")));
    }
    Ok(CATALOG.iter().filter(|t| ids.iter().any(|i| t.id.eq_ignore_ascii_case(i.as_ref().trim()))).collect())
}

// ---------------------------------------------------------------- registry (HKCU and HKLM)

fn root_of(key: &str) -> Option<(HKEY, &str)> {
    if let Some(k) = key.strip_prefix("HKCU\\") {
        Some((crate::system::admin::hkcu(), k))
    } else {
        key.strip_prefix("HKLM\\").map(|k| (HKEY_LOCAL_MACHINE, k))
    }
}

fn read(key: &str, name: &str) -> Data {
    read_exact(key, name).unwrap_or(Data::None)
}

/// A value as it is (`Data::None` = missing); nothing may be backed up from an error.
fn read_exact(key: &str, name: &str) -> std::result::Result<Data, WIN32_ERROR> {
    let (root, sub) = root_of(key).ok_or(ERROR_INVALID_PARAMETER)?;
    reg::read_exact_in(root, sub, name)
}

fn write(key: &str, name: &str, data: &Data) -> bool {
    root_of(key).is_some_and(|(root, sub)| reg::write_in(root, sub, name, data))
}

fn key_exists(key: &str) -> bool {
    root_of(key).is_some_and(|(root, sub)| reg::key_exists(root, sub))
}

/// Delete `key` if it has no values and no subkeys left (a key Aroot created).
fn remove_if_empty(key: &str) {
    if let Some((root, sub)) = root_of(key) {
        reg::remove_if_empty(root, sub);
    }
}

/// Is this process elevated (an administrator's full token)?
pub fn elevated() -> bool {
    use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).is_err() {
            return false;
        }
        let mut e = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let ok = GetTokenInformation(tok, TokenElevation, Some(&mut e as *mut _ as *mut _), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok();
        let _ = CloseHandle(tok);
        ok && e.TokenIsElevated != 0
    }
}

/// This PC takes Windows Insider builds (they need optional diagnostic data).
pub fn insider() -> bool {
    let k = "HKLM\\SOFTWARE\\Microsoft\\WindowsSelfHost\\Applicability";
    matches!(read(k, "BranchName"), Data::Sz(s) if !s.trim().is_empty()) || matches!(read(k, "EnablePreviewBuilds"), Data::Dword(1..))
}

// ---------------------------------------------------------------- state

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// None of its values is set as the tweak sets it.
    Off,
    /// Some are (set by hand, by another tool, or a write that failed half way).
    Partial,
    On,
}

fn state_of(t: &Tweak) -> State {
    let n = t.vals.iter().filter(|v| read(v.key, v.name) == Data::Dword(v.on)).count();
    if n == t.vals.len() {
        State::On
    } else if n == 0 {
        State::Off
    } else {
        State::Partial
    }
}

pub fn state(id: &str) -> Option<State> {
    find(id).map(state_of)
}

/// One row of what Settings shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub id: &'static str,
    pub state: State,
    /// Aroot saved its values (Restore puts them back).
    pub saved: bool,
}

/// Every tweak's state (registry reads only).
pub fn statuses() -> Vec<Status> {
    let saved = load(&backup_path()).unwrap_or_default();
    CATALOG.iter().map(|t| Status { id: t.id, state: state_of(t), saved: saved.iter().any(|s| s.id == t.id) }).collect()
}

// ---------------------------------------------------------------- backup file

/// What one tweak found before its first write.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Saved {
    pub id: String,
    /// Each value as it was (`Data::None` = missing).
    pub values: Vec<Entry>,
    /// Keys that did not exist (removed again when empty).
    pub created: Vec<String>,
}

pub fn backup_path() -> PathBuf {
    crate::system::admin::user_dir().join("tune-backup.json")
}

/// The backup: `{"version":1,"tweaks":[{"id","created":[...],"values":[...]}]}`; the values
/// use the look backup's encoding (full `HKCU\` / `HKLM\` key paths).
pub fn render(b: &[Saved]) -> String {
    let mut s = String::from("{\n  \"version\": 1,\n  \"tweaks\": [\n");
    for (i, t) in b.iter().enumerate() {
        let created = t.created.iter().map(|k| format!("\"{}\"", backup::esc(k))).collect::<Vec<_>>().join(", ");
        s.push_str(&format!("  {{\"id\": \"{}\", \"created\": [{created}], \"values\": [\n{}  ]}}", backup::esc(&t.id), backup::render_entries(&t.values)));
        s.push_str(if i + 1 < b.len() { ",\n" } else { "\n" });
    }
    s.push_str("  ]\n}\n");
    s
}

pub fn parse(text: &str) -> Option<Vec<Saved>> {
    let doc = crate::system::json::parse(text).ok()?;
    let mut out = Vec::new();
    for t in doc.get("tweaks")?.arr()? {
        let id = t.get("id")?.str()?.to_string();
        let mut created = Vec::new();
        for k in t.get("created")?.arr()? {
            created.push(k.str()?.to_string());
        }
        out.push(Saved { id, values: backup::parse_entries(t, "values")?, created });
    }
    Some(out)
}

/// Missing file = nothing saved; a file that can't be read is an error (never overwritten).
fn load(path: &Path) -> std::result::Result<Vec<Saved>, String> {
    backup::load(path, parse).map(Option::unwrap_or_default)
}

fn save(path: &Path, b: &[Saved]) -> std::result::Result<(), String> {
    if b.is_empty() {
        backup::remove(path)
    } else {
        backup::save(path, &render(b))
    }
}

// ---------------------------------------------------------------- apply / restore

/// Back up (first time only), then write every value of `tweaks`. Nothing is written when the
/// backup can't be saved. A tweak already saved keeps its first backup (the real original).
pub fn apply_at(tweaks: &[&Tweak], path: &Path) -> std::result::Result<(), String> {
    let mut b = load(path)?;
    for t in tweaks {
        if b.iter().any(|s| s.id == t.id) {
            continue;
        }
        let mut s = Saved { id: t.id.into(), ..Default::default() };
        for v in t.vals {
            let data = read_exact(v.key, v.name).map_err(|e| format!("{}\\{} could not be read ({}); nothing changed", v.key, v.name, e.0))?;
            s.values.push(Entry { key: v.key.into(), name: v.name.into(), data });
            if !key_exists(v.key) && !s.created.iter().any(|k| k == v.key) {
                s.created.push(v.key.into());
            }
        }
        b.push(s);
    }
    save(path, &b)?;
    let mut failed = Vec::new();
    for t in tweaks {
        for v in t.vals {
            if !write(v.key, v.name, &Data::Dword(v.on)) {
                failed.push(format!("{}\\{}", v.key, v.name));
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("could not write {} (Restore puts back what was written)", failed.join(", ")))
    }
}

/// What a restore did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub done: Vec<String>,
    /// Machine tweaks left for an elevated run.
    pub need_admin: Vec<String>,
    pub failed: Vec<String>,
}

/// Put back the saved values of `ids` (None = all), exactly as they were, and drop them from
/// the backup. HKLM values are written only when `machine_ok`; otherwise their tweak stays
/// saved (and listed in `need_admin`).
pub fn restore_at(ids: Option<&[&str]>, path: &Path, machine_ok: bool) -> std::result::Result<Restored, String> {
    let b = load(path)?;
    let mut keep = Vec::new();
    let mut out = Restored::default();
    // Working for another account, its backup file is the user's: only the catalog's values.
    let strict = crate::system::admin::for_user().is_some();
    for s in b {
        if ids.is_some_and(|ids| !ids.iter().any(|i| i.eq_ignore_ascii_case(&s.id))) {
            keep.push(s);
            continue;
        }
        if strict && !listed(&s) {
            log(&format!("tune: restore {}: the backup names values this tweak doesn't set; kept", s.id));
            out.failed.push(s.id.clone());
            keep.push(s);
            continue;
        }
        if !machine_ok && s.values.iter().any(|e| e.key.starts_with("HKLM\\")) {
            out.need_admin.push(s.id.clone());
            keep.push(s);
            continue;
        }
        let mut ok = true;
        for e in &s.values {
            if !write(&e.key, &e.name, &e.data) {
                ok = false;
            }
        }
        if ok {
            for k in &s.created {
                remove_if_empty(k);
            }
            out.done.push(s.id);
        } else {
            out.failed.push(s.id.clone());
            keep.push(s);
        }
    }
    save(path, &keep)?;
    Ok(out)
}

/// Every value and created key of a saved tweak is one the catalog lists for it.
fn listed(s: &Saved) -> bool {
    let Some(t) = find(&s.id) else { return false };
    let has = |k: &str, n: Option<&str>| t.vals.iter().any(|v| v.key.eq_ignore_ascii_case(k) && n.is_none_or(|n| v.name.eq_ignore_ascii_case(n)));
    s.values.iter().all(|e| has(&e.key, Some(&e.name))) && s.created.iter().all(|k| has(k, None))
}

/// Apply `ids` (validated). Machine tweaks need this process to be elevated.
pub fn apply<S: AsRef<str>>(ids: &[S]) -> std::result::Result<(), String> {
    let tweaks = validate(ids)?;
    if tweaks.iter().any(|t| t.scope == Scope::Machine) && !elevated() {
        return Err("these settings need an administrator: run aroot --tune apply as administrator".into());
    }
    if insider() {
        if let Some(t) = tweaks.iter().find(|t| t.not_on_insider) {
            return Err(format!("{} is not changed on a Windows Insider build (it needs optional diagnostic data)", t.id));
        }
    }
    let r = apply_at(&tweaks, &backup_path());
    let who = crate::system::admin::for_user().map(|u| format!(" for {}", u.sid)).unwrap_or_default();
    log(&format!("tune: apply {}{who} -> {}", tweaks.iter().map(|t| t.id).collect::<Vec<_>>().join(" "), r.as_ref().err().map(|e| e.as_str()).unwrap_or("ok")));
    r
}

/// Restore `ids` (validated) or everything saved.
pub fn restore(ids: Option<&[&str]>) -> std::result::Result<Restored, String> {
    if let Some(ids) = ids {
        validate(ids)?;
    }
    let r = restore_at(ids, &backup_path(), elevated());
    log(&format!("tune: restore -> {r:?}"));
    r
}

pub fn restore_all() -> std::result::Result<Restored, String> {
    restore(None)
}

/// Saved machine tweaks (Restore needs an administrator for them).
pub fn saved_machine() -> Vec<String> {
    load(&backup_path()).unwrap_or_default().into_iter().filter(|s| s.values.iter().any(|e| e.key.starts_with("HKLM\\"))).map(|s| s.id).collect()
}

// ---------------------------------------------------------------- the elevated run

static BUSY: AtomicBool = AtomicBool::new(false);

/// An elevated `--tune` run is waiting for UAC or working.
pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// Run `aroot --tune <verb> <ids>` as administrator on a worker (one UAC prompt), then `done`.
/// Ids are validated here and again by the elevated process.
pub fn run_elevated(verb: &'static str, ids: Vec<&'static str>, done: impl FnOnce() + Send + 'static) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let r = std::thread::Builder::new().name("aroot-tune".into()).spawn(move || {
        let who = crate::system::admin::for_args();
        let mut args = vec!["--tune", verb];
        args.extend(ids.iter().copied());
        args.extend(who.iter().map(|s| s.as_str()));
        if let Err(e) = crate::system::identity::elevated(&args) {
            log(&format!("tune: {verb}: {e}"));
        }
        BUSY.store(false, Ordering::Release);
        done();
    });
    if r.is_err() {
        BUSY.store(false, Ordering::Release);
    }
}

// ---------------------------------------------------------------- CLI

fn state_name(s: State) -> &'static str {
    match s {
        State::Off => "off",
        State::Partial => "partial",
        State::On => "on",
    }
}

/// `aroot --tune list | status | apply <ids…> | restore [ids…]`.
pub fn cli(args: &[String]) -> i32 {
    // `--for <SID> <folder>`: the account an elevated run works for (`admin::for_user`).
    let args = match crate::system::admin::split_for(args).and_then(|(rest, who)| match who {
        Some((sid, dir)) => crate::system::admin::set_for(&sid, &dir).map(|_| rest),
        None => Ok(rest),
    }) {
        Ok(a) => a,
        Err(e) => {
            log(&format!("tune: refused ({e})"));
            println!("error: {e}");
            return 2;
        }
    };
    let verb = args.first().map(|s| s.as_str()).unwrap_or("status");
    let rest: Vec<&str> = args.iter().skip(1).map(|s| s.as_str()).take_while(|a| !a.starts_with("--")).collect();
    match verb {
        "list" | "status" => {
            let st = statuses();
            for (t, s) in CATALOG.iter().zip(&st) {
                let scope = if t.scope == Scope::Machine { "machine" } else { "user" };
                if verb == "list" {
                    println!("{:<12} {:<8} {:<8} {}", t.id, scope, state_name(s.state), t.title);
                } else {
                    println!("{}={}{}", t.id, state_name(s.state), if s.saved { " saved" } else { "" });
                }
            }
            if verb == "status" {
                println!("elevated={} insider={} backup={}", elevated(), insider(), backup_path().exists());
            }
            0
        }
        "apply" => match apply(&rest) {
            Ok(()) => {
                println!("applied {}", rest.join(" "));
                0
            }
            Err(e) => {
                println!("error: {e}");
                1
            }
        },
        "restore" => match restore(if rest.is_empty() { None } else { Some(&rest) }) {
            Ok(r) => {
                println!("restored {}", if r.done.is_empty() { "nothing".into() } else { r.done.join(" ") });
                if !r.need_admin.is_empty() {
                    println!("needs administrator: {} (run aroot --tune restore as administrator)", r.need_admin.join(" "));
                }
                if !r.failed.is_empty() {
                    println!("failed: {} (the backup is kept)", r.failed.join(" "));
                }
                i32::from(!r.failed.is_empty() || !r.need_admin.is_empty())
            }
            Err(e) => {
                println!("error: {e}");
                1
            }
        },
        v => {
            println!("unknown verb {v:?} (list | status | apply <ids> | restore [ids])");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_sound() {
        let mut seen = std::collections::HashSet::new();
        for t in CATALOG {
            assert!(!t.vals.is_empty(), "{}", t.id);
            assert!(t.id.chars().all(|c| c.is_ascii_lowercase()), "{}", t.id);
            for v in t.vals {
                let machine = v.key.starts_with("HKLM\\");
                assert!(machine || v.key.starts_with("HKCU\\"), "{}", v.key);
                assert_eq!(machine, t.scope == Scope::Machine, "{}: scope matches the hive", t.id);
                assert!(seen.insert((v.key.to_lowercase(), v.name.to_lowercase())), "{}\\{} in two tweaks", v.key, v.name);
            }
        }
        // Never: games, Xbox services, SysMain/Prefetch, Game Mode.
        for t in CATALOG {
            for v in t.vals {
                let k = v.key.to_lowercase();
                assert!(!k.contains("xbl") && !k.contains("xbox") && !k.contains("sysmain") && !k.contains("prefetch") && !k.contains("gamebar"), "{}", v.key);
                assert_ne!(v.name, "AutoGameModeEnabled");
            }
        }
    }

    #[test]
    fn ids_are_validated() {
        assert_eq!(validate(&["tips", "widgets"]).map(|v| v.len()), Ok(2));
        assert_eq!(validate(&["TIPS", "tips"]).map(|v| v.len()), Ok(1), "case and duplicates");
        assert!(validate(&["tips", "nope"]).is_err(), "one unknown id refuses all");
        assert!(validate::<&str>(&[]).is_err());
        assert!(validate(&["--restore-shell"]).is_err());
        assert!(validate(&["tips;reg delete"]).is_err());
    }

    #[test]
    fn backup_text_round_trips() {
        let b = vec![Saved {
            id: "x".into(),
            values: vec![
                Entry { key: "HKCU\\Software\\A".into(), name: "n".into(), data: Data::None },
                Entry { key: "HKLM\\SOFTWARE\\B \"q\"".into(), name: "m".into(), data: Data::Dword(7) },
            ],
            created: vec!["HKCU\\Software\\A".into()],
        }];
        assert_eq!(parse(&render(&b)), Some(b));
        assert_eq!(parse("{\"version\":1,\"tweaks\":[]}"), Some(vec![]));
        assert_eq!(parse("{"), None);
    }

    const TEST_KEY: &str = "HKCU\\Software\\Aroot-test\\tune-roundtrip";
    const TEST_SUB: &str = "HKCU\\Software\\Aroot-test\\tune-roundtrip\\made";
    static TEST: Tweak = Tweak {
        id: "test",
        title: "",
        about: "",
        effect: "",
        scope: Scope::User,
        after: After::Now,
        not_on_insider: false,
        vals: &[v(TEST_KEY, "Present", 0), v(TEST_KEY, "Missing", 1), v(TEST_SUB, "New", 5)],
    };

    fn drop_key() {
        use windows::core::w;
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, w!("Software\\Aroot-test\\tune-roundtrip"));
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, w!("Software\\Aroot-test"));
        }
    }

    #[test]
    fn apply_then_restore_is_exact() {
        drop_key();
        let path = std::env::temp_dir().join(format!("aroot-tune-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert!(write(TEST_KEY, "Present", &Data::Sz("keep me".into())));
        assert_eq!(state_of(&TEST), State::Off);
        apply_at(&[&TEST], &path).expect("applied");
        assert_eq!(state_of(&TEST), State::On);
        assert_eq!(read(TEST_KEY, "Present"), Data::Dword(0));
        // Applied twice: the first backup (the real original) stays.
        apply_at(&[&TEST], &path).expect("again");
        let b = load(&path).expect("backup");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].values[0].data, Data::Sz("keep me".into()));
        assert_eq!(b[0].values[1].data, Data::None);
        assert_eq!(b[0].created, vec![TEST_SUB.to_string()]);
        // A user restore leaves nothing machine-only behind.
        let r = restore_at(None, &path, false).expect("restored");
        assert_eq!(r.done, vec!["test".to_string()]);
        assert_eq!(read(TEST_KEY, "Present"), Data::Sz("keep me".into()));
        assert_eq!(read(TEST_KEY, "Missing"), Data::None);
        assert!(!key_exists(TEST_SUB), "the key Aroot made is gone");
        assert!(key_exists(TEST_KEY), "the key that was there stays");
        assert!(!path.exists(), "an empty backup is removed");
        assert_eq!(restore_at(None, &path, false).map(|r| r.done.len()), Ok(0));
        // An unreadable backup is never overwritten.
        std::fs::write(&path, "garbage").unwrap();
        assert!(apply_at(&[&TEST], &path).is_err());
        assert_eq!(read(TEST_KEY, "Missing"), Data::None, "nothing written");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "garbage");
        let _ = std::fs::remove_file(&path);
        drop_key();
    }

    #[test]
    fn machine_entries_wait_for_an_administrator() {
        let path = std::env::temp_dir().join(format!("aroot-tune-m-{}.json", std::process::id()));
        let b = vec![Saved { id: "widgets".into(), values: vec![Entry { key: "HKLM\\SOFTWARE\\Aroot-test-never".into(), name: "x".into(), data: Data::None }], created: vec![] }];
        save(&path, &b).unwrap();
        let r = restore_at(None, &path, false).unwrap();
        assert_eq!(r.need_admin, vec!["widgets".to_string()]);
        assert_eq!(load(&path).unwrap(), b, "kept as it was");
        let _ = std::fs::remove_file(&path);
    }
}
