//! "Take over Windows" (ADR-023, vault: One Aroot): Aroot stays on top of a running Explorer, and
//! one switch hands it the Win+ letters Explorer is willing to let go of.
//!
//! How: HKCU `Explorer\Advanced\DisabledHotkeys` (REG_SZ, each character = one key Explorer
//! leaves alone in every Win+ combination, more than 22 characters = ignored). Explorer reads it
//! only when it starts as the shell, so turning the switch on or off needs one sign-out; until
//! then the switch is **Pending**. Aroot then registers the freed chords itself
//! (`hotkeys::register_companion`, `RegisterHotKey`, no hook) and routes them through the same
//! actions as shell mode.
//!
//! States: **Off** (nothing written) → **Pending** (values written, Explorer still runs with the
//! old ones: sign out) → **On** (Explorer started with them: the freed letters register) and back
//! (Off with Explorer still running with the letters freed is Pending too).
//!
//! Exact restore: before the first write, the old `DisabledHotkeys` (present or missing) and, for
//! the record, `HideIcons` / `TaskbarDa` / `ShowTaskViewButton` (never changed here) go to
//! `%APPDATA%\aroot\takeover-backup.json`. Off writes the old value back (deletes it when it was
//! missing) and removes the backup. HKCU only, never HKLM; nothing is injected or hooked.
//! `--takeover off`, `--restore-shell` and the uninstaller all restore.
//!
//! Two optional parts (`Part`): Win+A and Win+N are not in the taskbar's hotkey list, so
//! `DisabledHotkeys` alone leaves them to Windows. Per-user policies under HKCU
//! `Software\Policies\Microsoft\Windows\Explorer` remove Windows' panels behind them:
//! `DisableControlCenter=1` (Quick Settings, config `takeover_quick_settings`, default on) and
//! `DisableNotificationCenter=1` (Notification Center and the calendar flyout, config
//! `takeover_notification_center`, default off, and never while the notification takeover is on:
//! it may stop Windows keeping the toasts that takeover reads). Each part's old value goes into
//! the same backup (`policies`, plus `created` when Aroot made the policy key) before it is
//! written; a backup without them (older Aroot) restores as before. Also live after a sign-out.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::backup;
use crate::system::reg::{self, Data, Entry};
use crate::util::log;

/// Explorer's per-user settings key (HKCU).
pub const ADVANCED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced";
pub const VALUE: &str = "DisabledHotkeys";
/// Explorer ignores a longer `DisabledHotkeys` altogether.
pub const MAX_CHARS: usize = 22;
/// The Win+ letters Aroot answers itself, most wanted first (kept first when a user's own value
/// leaves too little room): S Spotlight, D Show Desktop, A Control Center, N Notification
/// Center, Q Spotlight (Windows' second search key), T keyboard focus in the Dock (the taskbar's
/// own focus key would only reveal the hidden taskbar). E, R, X, I and the digits stay
/// Explorer's: Aroot has no better File Explorer, Run box, Win+X menu or Settings app.
pub const LETTERS: &str = "SDANQT";
/// Recorded in the backup (what the takeover found), never written.
pub const RECORDED: [&str; 3] = ["HideIcons", "TaskbarDa", "ShowTaskViewButton"];
/// The per-user Explorer policies key (HKCU; created when missing, removed again when Aroot
/// created it and it is empty).
pub const POLICY_KEY: &str = "Software\\Policies\\Microsoft\\Windows\\Explorer";

/// An optional part of the takeover: one policy value that frees one Win+ letter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// `DisableControlCenter=1`: Windows' Quick Settings gone, Win+A opens Aroot's Control Center.
    QuickSettings,
    /// `DisableNotificationCenter=1`: Windows' Notification Center (and calendar flyout) gone,
    /// Win+N opens Aroot's.
    NotificationCenter,
}

impl Part {
    pub const ALL: [Part; 2] = [Part::QuickSettings, Part::NotificationCenter];

    /// The policy value written (DWORD 1).
    pub fn value(self) -> &'static str {
        match self {
            Part::QuickSettings => "DisableControlCenter",
            Part::NotificationCenter => "DisableNotificationCenter",
        }
    }

    /// The Win+ letter it frees.
    pub fn letter(self) -> char {
        match self {
            Part::QuickSettings => 'A',
            Part::NotificationCenter => 'N',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Part::QuickSettings => "Quick Settings (Win+A)",
            Part::NotificationCenter => "Notification Center (Win+N)",
        }
    }
}

/// Which parts are written while the switch is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Parts {
    pub quick_settings: bool,
    pub notification_center: bool,
}

impl Parts {
    pub fn has(self, p: Part) -> bool {
        match p {
            Part::QuickSettings => self.quick_settings,
            Part::NotificationCenter => self.notification_center,
        }
    }
}

/// Why the Notification Center part is not written although chosen.
pub const NC_REFUSED: &str = "the Notification Center part stays off while the notification takeover is on (Windows may stop keeping the toasts it reads)";

/// The parts from the config's choices. The Notification Center part is refused while the
/// notification takeover is on (the reason is returned for the log). Pure: unit tested.
pub fn select_parts(quick_settings: bool, notification_center: bool, notify_takeover: bool) -> (Parts, Option<&'static str>) {
    let refused = notification_center && notify_takeover;
    (Parts { quick_settings, notification_center: notification_center && !notify_takeover }, refused.then_some(NC_REFUSED))
}

/// The parts config.ini asks for (`--takeover on` without a running Aroot). Logs a refusal.
pub fn parts_from(c: &crate::config::Config) -> Parts {
    let (p, why) = select_parts(c.takeover_quick_settings, c.takeover_notification_center, c.notify_takeover);
    if let Some(why) = why {
        log(&format!("take over: {why}"));
    }
    p
}

/// Where the switch stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Nothing written; Explorer owns its keys.
    Off,
    /// The registry and the running Explorer disagree: a sign-out finishes the change.
    Pending,
    /// Explorer started with the letters freed; Aroot answers them.
    On,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Pending => "pending (sign out to finish)",
            State::On => "on",
        }
    }
}

// ---------------------------------------------------------------- the value

/// `DisabledHotkeys` with Aroot's letters added to `existing` (the user's own characters stay,
/// in their order, each once). Ours are added in `ours`' order while there is room for them
/// (≤ `MAX_CHARS`). Returns (value, our letters that did not fit). Pure: unit tested.
pub fn build_value(existing: &str, ours: &str) -> (String, String) {
    let mut out = String::new();
    for c in existing.chars().filter(|c| !c.is_control()) {
        if !out.contains(c) {
            out.push(c);
        }
    }
    let mut dropped = String::new();
    for c in ours.chars() {
        if out.contains(c) {
            continue;
        }
        if out.chars().count() < MAX_CHARS {
            out.push(c);
        } else {
            dropped.push(c);
        }
    }
    (out, dropped)
}

fn text_of(d: &Data) -> Option<&str> {
    match d {
        Data::Sz(s) | Data::ExpandSz(s) => Some(s),
        _ => None,
    }
}

// ---------------------------------------------------------------- backup file

/// What `enable` found and wrote.
#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    /// The `DisabledHotkeys` Aroot wrote.
    pub written: String,
    /// `DisabledHotkeys` as it was (`Data::None` = missing), then the recorded values.
    pub values: Vec<Entry>,
    /// The parts written: each policy value as it was before Aroot wrote 1 (empty in backups
    /// of older Aroot versions).
    pub policies: Vec<Entry>,
    /// Policy keys Aroot created (removed again on restore when empty).
    pub created: Vec<String>,
    /// Turning off got as far as putting `DisabledHotkeys` back; a part is still to restore.
    /// The switch counts as off then (`written`).
    pub hotkeys_back: bool,
}

impl Backup {
    fn original(&self) -> Option<&Entry> {
        self.values.iter().find(|e| e.name.eq_ignore_ascii_case(VALUE))
    }

    fn policy(&self, p: Part) -> Option<usize> {
        self.policies.iter().position(|e| e.name.eq_ignore_ascii_case(p.value()))
    }
}

pub fn render(b: &Backup) -> String {
    let created = b.created.iter().map(|k| format!("\"{}\"", backup::esc(k))).collect::<Vec<_>>().join(", ");
    let back = if b.hotkeys_back { ",\n  \"hotkeys_restored\": true" } else { "" };
    format!(
        "{{\n  \"version\": 2,\n  \"written\": \"{}\",\n  \"values\": [\n{}  ],\n  \"policies\": [\n{}  ],\n  \"created\": [{created}]{back}\n}}\n",
        backup::esc(&b.written),
        backup::render_entries(&b.values),
        backup::render_entries(&b.policies)
    )
}

/// Version 1 backups (no `policies` / `created`) read as having no parts written.
pub fn parse(text: &str) -> Option<Backup> {
    let doc = crate::system::json::parse(text).ok()?;
    let written = doc.get("written")?.str()?.to_string();
    let values = backup::parse_entries(&doc, "values")?;
    let policies = match doc.get("policies") {
        Some(_) => backup::parse_entries(&doc, "policies")?,
        None => Vec::new(),
    };
    let created = match doc.get("created") {
        Some(v) => v.arr()?.iter().map(|k| k.str().map(String::from)).collect::<Option<Vec<_>>>()?,
        None => Vec::new(),
    };
    let hotkeys_back = doc.get("hotkeys_restored").is_some_and(|v| matches!(v, crate::system::json::Value::Bool(true)));
    let b = Backup { written, values, policies, created, hotkeys_back };
    b.original()?;
    Some(b)
}

fn save(path: &Path, b: &Backup) -> std::result::Result<(), String> {
    backup::save(path, &render(b))
}

// ---------------------------------------------------------------- policy keys

fn key_exists(key: &str) -> bool {
    reg::key_exists(HKEY_CURRENT_USER, key)
}

fn remove_if_empty(key: &str) {
    reg::remove_if_empty(HKEY_CURRENT_USER, key)
}

/// The parts written follow `parts`: a new one is backed up (file saved first), then written;
/// one no longer wanted goes back to its old value; a written one changed since is written
/// again. Keys Aroot created go again once no part is left. Errors are collected; the backup
/// always matches what is written.
fn sync_parts(b: &mut Backup, pkey: &str, path: &Path, parts: Parts) -> std::result::Result<(), String> {
    let before = render(b);
    let mut errs = Vec::new();
    for p in Part::ALL {
        let name = p.value();
        match (parts.has(p), b.policy(p)) {
            (true, None) => {
                // Never backed up from a failed read: restoring it would delete the value.
                let Ok(old) = reg::read_exact(pkey, name) else {
                    errs.push(format!("{name} could not be read; not written"));
                    continue;
                };
                // Nothing the elevated helper could put back later: leave such a value alone.
                if crate::system::admin::PolicyTo::from_data(&old).is_none() {
                    errs.push(format!("{name} already has a value of its own; not written"));
                    continue;
                }
                let made = !key_exists(pkey) && !b.created.iter().any(|k| k.eq_ignore_ascii_case(pkey));
                b.policies.push(Entry { key: pkey.into(), name: name.into(), data: old });
                if made {
                    b.created.push(pkey.into());
                }
                if let Err(e) = save(path, b) {
                    b.policies.pop();
                    if made {
                        b.created.pop();
                    }
                    errs.push(format!("{}: {e}; not written", p.label()));
                    continue;
                }
                if reg::write(&Entry { key: pkey.into(), name: name.into(), data: Data::Dword(1) }) || policy_elevated(pkey, name, &Data::Dword(1)) {
                    log(&format!("take over: {name}=1 written ({}; sign out to finish)", p.label()));
                } else {
                    b.policies.pop();
                    if made {
                        b.created.pop();
                        remove_if_empty(pkey);
                    }
                    let _ = save(path, b);
                    errs.push(format!("{name} could not be written"));
                }
            }
            (true, Some(i)) => {
                let key = b.policies[i].key.clone();
                if reg::read(&key, name) != Data::Dword(1) {
                    if reg::write(&Entry { key: key.clone(), name: name.into(), data: Data::Dword(1) }) || policy_elevated(&key, name, &Data::Dword(1)) {
                        log(&format!("take over: {name} was changed since; 1 written again"));
                    } else {
                        errs.push(format!("{name} could not be written again"));
                    }
                }
            }
            (false, Some(i)) => {
                let back = &b.policies[i];
                // (As it was already, e.g. removed by hand: the key may not be writable here.)
                let same = reg::read_exact(&back.key, name).is_ok_and(|now| now == back.data);
                if same || reg::write(back) || policy_elevated(&back.key, name, &back.data) {
                    b.policies.remove(i);
                    log(&format!("take over: {name} restored ({} back to Windows after a sign-out)", p.label()));
                } else {
                    errs.push(format!("{name} could not be restored; kept in the backup"));
                }
            }
            (false, None) => {}
        }
    }
    if b.policies.is_empty() && !b.created.is_empty() {
        for k in b.created.drain(..).rev() {
            remove_if_empty(&k);
        }
    }
    if render(b) != before {
        if let Err(e) = save(path, b) {
            errs.push(e);
        }
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

pub fn backup_path() -> PathBuf {
    crate::config::dir().join("takeover-backup.json")
}

/// Ok(None) = nothing saved; Err = a backup that can't be read (never overwritten: it may hold
/// the only copy).
fn load(path: &Path) -> std::result::Result<Option<Backup>, String> {
    backup::load(path, parse)
}

// ---------------------------------------------------------------- enable / disable

/// Back up, then write `DisabledHotkeys` under `key` (HKCU), then the chosen `parts` under
/// `pkey`. Already on: only makes sure the value is still there and the parts follow `parts`.
/// Returns the value written. Nothing changes when the backup can't be saved. A part that fails
/// is an error with `DisabledHotkeys` on. `key` / `pkey` / `path` are parameters for the tests
/// (temporary keys and file).
pub fn enable_at(key: &str, pkey: &str, path: &Path, parts: Parts) -> std::result::Result<String, String> {
    let mut b = enable_hotkeys(key, path)?;
    sync_parts(&mut b, pkey, path, parts)?;
    Ok(b.written)
}

fn enable_hotkeys(key: &str, path: &Path) -> std::result::Result<Backup, String> {
    if let Some(mut b) = load(path)? {
        if b.hotkeys_back {
            // A turn-off that stopped half way: `DisabledHotkeys` is the user's again (and may
            // have been changed since), so what is there now is the original to keep.
            let (original, value) = plan(key)?;
            b.written = value.clone();
            match b.values.iter_mut().find(|e| e.name.eq_ignore_ascii_case(VALUE)) {
                Some(e) => *e = original,
                None => b.values.insert(0, original),
            }
            b.hotkeys_back = false;
            save(path, &b).map_err(|e| format!("{e}; nothing changed"))?;
            if !reg::write(&Entry { key: key.into(), name: VALUE.into(), data: Data::Sz(value) }) {
                b.hotkeys_back = true;
                let _ = save(path, &b);
                return Err(format!("{VALUE} could not be written; nothing changed"));
            }
            return Ok(b);
        }
        let cur = reg::read(key, VALUE);
        if text_of(&cur) != Some(b.written.as_str()) {
            if !reg::write(&Entry { key: key.into(), name: VALUE.into(), data: Data::Sz(b.written.clone()) }) {
                return Err(format!("{VALUE} could not be written"));
            }
            log(&format!("take over: {VALUE} was changed since; \"{}\" written again", b.written));
        }
        return Ok(b);
    }
    let (original, value) = plan(key)?;
    let mut values = vec![original];
    for n in RECORDED {
        values.push(Entry { key: key.into(), name: n.into(), data: reg::read(key, n) });
    }
    let b = Backup { written: value.clone(), values, policies: Vec::new(), created: Vec::new(), hotkeys_back: false };
    save(path, &b).map_err(|e| format!("{e}; nothing changed"))?;
    if !reg::write(&Entry { key: key.into(), name: VALUE.into(), data: Data::Sz(value) }) {
        let _ = std::fs::remove_file(path);
        return Err(format!("{VALUE} could not be written; nothing changed"));
    }
    Ok(b)
}

/// `DisabledHotkeys` under `key` as it is now (the original to keep) and the value to write.
fn plan(key: &str) -> std::result::Result<(Entry, String), String> {
    // Never backed up from a failed read: restoring it would delete the user's own value.
    let original = reg::read_exact(key, VALUE).map_err(|e| format!("{VALUE} could not be read ({}); nothing changed", e.0))?;
    let existing = text_of(&original).unwrap_or("").to_string();
    let (value, dropped) = build_value(&existing, LETTERS);
    if !LETTERS.chars().any(|c| value.contains(c)) {
        return Err(format!("{VALUE} has no room left (\"{existing}\")"));
    }
    if !dropped.is_empty() {
        log(&format!("take over: {VALUE} is nearly full; Explorer keeps Win+{}", dropped.chars().map(String::from).collect::<Vec<_>>().join(", Win+")));
    }
    Ok((Entry { key: key.into(), name: VALUE.into(), data: original }, value))
}

/// Put `DisabledHotkeys` and every part written back exactly as the backup has them (deleted
/// when they were missing; a policy key Aroot created goes when empty), then remove the backup.
/// Ok(false) = there was nothing to restore. The backup stays (with what is still to restore)
/// when a value can't be written. Old backups without parts restore as before.
pub fn disable_at(key: &str, path: &Path) -> std::result::Result<bool, String> {
    let Some(mut b) = load(path)? else { return Ok(false) };
    let orig = b.original().ok_or("the backup has no DisabledHotkeys entry; kept")?;
    // Put back by an earlier turn-off that could not finish: the user's own since then, never
    // written over again.
    if !b.hotkeys_back {
        let cur = reg::read(key, VALUE);
        if text_of(&cur) != Some(b.written.as_str()) {
            log(&format!("take over: {VALUE} was changed since Aroot wrote it; the original goes back anyway"));
        }
        if !reg::write(&Entry { key: key.into(), name: VALUE.into(), data: orig.data.clone() }) {
            return Err(format!("{VALUE} could not be restored; the backup is kept"));
        }
    }
    // The parts: none wanted. The backup says first that `DisabledHotkeys` is back already (a
    // part that fails leaves the switch off, with that part still to restore).
    if !b.policies.is_empty() || !b.created.is_empty() {
        if !b.hotkeys_back {
            b.hotkeys_back = true;
            if let Err(e) = save(path, &b) {
                log(&format!("take over: {e}"));
            }
        }
        let pkey = b.policies.first().map(|e| e.key.clone()).unwrap_or_else(|| POLICY_KEY.into());
        sync_parts(&mut b, &pkey, path, Parts::default()).map_err(|e| format!("{VALUE} restored, but {e}"))?;
    }
    std::fs::remove_file(path).map_err(|e| format!("restored, but the backup could not be removed: {e}"))?;
    Ok(true)
}

/// HKCU `Software\Policies` is writable by administrators only: the one policy value through the
/// elevated helper (one UAC prompt). Only Explorer's own policy key, only Aroot's two values;
/// never in tests (they use their own key, which needs no elevation).
fn policy_elevated(key: &str, name: &str, to: &Data) -> bool {
    use crate::system::admin::{run_now, Op, PolicyTo, PolicyValue};
    if !key.eq_ignore_ascii_case(POLICY_KEY) || cfg!(test) {
        return false;
    }
    let (Some(v), Some(to)) = (PolicyValue::from_value(name), PolicyTo::from_data(to)) else { return false };
    if QUIET.with(|q| q.get()) {
        log(&format!("take over: {name} needs administrator permission; not asked now (switch the part off and on again in Settings to apply it)"));
        return false;
    }
    run_now(&Op::ExplorerPolicy(v, to)) && reg::read(key, name) == to.data()
}

pub fn enable(parts: Parts) -> std::result::Result<String, String> {
    enable_at(ADVANCED, POLICY_KEY, &backup_path(), parts)
}

pub fn disable() -> std::result::Result<bool, String> {
    disable_at(ADVANCED, &backup_path())
}

/// The switch is on in the registry (Aroot's values are written; a turn-off that only has a
/// part left to restore counts as off).
pub fn written() -> bool {
    let p = backup_path();
    // (One that can't be read: written, as far as anyone knows.)
    load(&p).map_or(true, |b| b.is_some_and(|b| !b.hotkeys_back))
}

/// Off, with a part still to put back (a turn-off that could not finish).
pub fn left_over() -> bool {
    load(&backup_path()).ok().flatten().is_some_and(|b| b.hotkeys_back)
}

/// What the app's start has to do about the switch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AtStart {
    Nothing,
    /// The registry follows config.ini's switch.
    Switch,
    /// On already: its parts follow config.ini.
    Parts,
    /// Off, but an earlier turn-off left a part behind: put it back.
    Leftover,
}

/// `on` = config.ini's switch, `written` / `left_over` as above, `parts_same` = the parts written
/// are the ones wanted. Pure: unit tested.
pub fn at_start(on: bool, written: bool, left_over: bool, parts_same: bool) -> AtStart {
    if on != written {
        AtStart::Switch
    } else if on && !parts_same {
        AtStart::Parts
    } else if !on && left_over {
        AtStart::Leftover
    } else {
        AtStart::Nothing
    }
}

/// The state from what was written and what the running Explorer does. Pure: unit tested.
/// `explorer_shell` false (shell mode, or Explorer is not up): nothing to free yet.
pub fn classify(written: bool, explorer_shell: bool, released: bool) -> State {
    if !explorer_shell {
        return if written { State::Pending } else { State::Off };
    }
    match (written, released) {
        (false, false) => State::Off,
        (true, true) => State::On,
        _ => State::Pending,
    }
}

pub fn state() -> State {
    classify(written(), explorer_is_shell(), released())
}

/// The parts written now (from the backup).
pub fn parts_written() -> Parts {
    let b = load(&backup_path()).ok().flatten();
    let has = |p: Part| b.as_ref().is_some_and(|b| b.policy(p).is_some());
    Parts { quick_settings: has(Part::QuickSettings), notification_center: has(Part::NotificationCenter) }
}

/// A part's state: written or not (the backup), and whether Windows let go of its letter
/// (Aroot holds it, or Win+<letter> is free).
pub fn part_state(p: Part) -> State {
    classify(parts_written().has(p), explorer_is_shell(), letter_released(p.letter()))
}

/// How `--takeover status` names a part's state.
pub fn part_text(p: Part, written: bool, st: State) -> String {
    let what = match (written, st) {
        (_, State::On) => "live",
        (true, _) => "written, pending sign-out",
        (false, State::Pending) => "removed, pending sign-out",
        (false, _) => "off",
    };
    format!("{}: {what} ({}\\{}={})", p.label(), POLICY_KEY, p.value(), if written { "1" } else { "as before" })
}

/// Turn the switch on (with `parts`) or off; the state afterwards (Pending = a sign-out
/// finishes it). On again with other parts: only the parts change.
pub fn set(on: bool, parts: Parts) -> std::result::Result<State, String> {
    // One change at a time (the app runs them on a worker; a second one waits its turn).
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    if on {
        let was = written();
        let v = enable(parts)?;
        if !was {
            log(&format!("take over: on ({VALUE} = \"{v}\")"));
        }
    } else if disable()? {
        log(&format!("take over: off ({VALUE} restored)"));
    }
    Ok(state())
}

thread_local! {
    /// `set_quiet` runs: a part that needs elevation is logged, not asked for.
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `set` without a UAC prompt (the app's start: nothing may wait on a prompt there). A part
/// that needs administrator permission stays as it is and the log says so.
pub fn set_quiet(on: bool, parts: Parts) -> std::result::Result<State, String> {
    QUIET.with(|q| q.set(true));
    let r = set(on, parts);
    QUIET.with(|q| q.set(false));
    r
}

// ---------------------------------------------------------------- is Explorer letting go?

/// Aroot (this process) holds at least one freed letter right now.
static HELD: AtomicBool = AtomicBool::new(false);
/// A named event that tells other `aroot.exe` processes (`--takeover status`) that the running
/// one holds the letters (a probe of theirs would only find them taken).
static MARK: AtomicIsize = AtomicIsize::new(0);
const MARK_NAME: PCWSTR = w!("Local\\aroot.TakeoverHeld");

/// Per letter Aroot holds (`Local\aroot.TakeoverHeld.<letter>`, so `--takeover status` can
/// tell each part's letter): (letter, event handle).
static LETTER_MARKS: Mutex<Vec<(char, isize)>> = Mutex::new(Vec::new());

fn letter_mark_name(c: char) -> Vec<u16> {
    crate::util::wide(&format!("Local\\aroot.TakeoverHeld.{c}"))
}

/// `hotkeys::register_companion`: the freed letters registered now ("" = none).
pub fn set_held(letters: &str) {
    if let Ok(mut marks) = LETTER_MARKS.lock() {
        marks.retain(|&(c, h)| {
            let keep = letters.contains(c);
            if !keep {
                unsafe {
                    let _ = CloseHandle(HANDLE(h as *mut _));
                }
            }
            keep
        });
        for c in letters.chars() {
            if !marks.iter().any(|&(m, _)| m == c) {
                let name = letter_mark_name(c);
                if let Ok(h) = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) } {
                    marks.push((c, h.0 as isize));
                }
            }
        }
    }
    let on = !letters.is_empty();
    if HELD.swap(on, Ordering::Relaxed) == on {
        return;
    }
    unsafe {
        if on {
            if let Ok(h) = CreateEventW(None, true, false, MARK_NAME) {
                MARK.store(h.0 as isize, Ordering::Relaxed);
            }
        } else {
            let h = MARK.swap(0, Ordering::Relaxed);
            if h != 0 {
                let _ = CloseHandle(HANDLE(h as *mut _));
            }
        }
    }
}

fn held_elsewhere() -> bool {
    unsafe {
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, MARK_NAME) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    }
}

/// Windows let go of Win+`c`: Aroot (this or the running one) holds it, or it is free.
fn letter_released(c: char) -> bool {
    let here = LETTER_MARKS.lock().is_ok_and(|m| m.iter().any(|&(m, _)| m == c));
    let elsewhere = unsafe {
        let name = letter_mark_name(c);
        match OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) {
            Ok(h) => {
                let _ = CloseHandle(h);
                true
            }
            Err(_) => false,
        }
    };
    here || elsewhere || chord_free(MOD_WIN, c as u32)
}

/// Explorer is the shell (its desktop window is the shell window).
fn explorer_is_shell() -> bool {
    if super::is_shell() {
        return false;
    }
    let h = unsafe { GetShellWindow() };
    if h.is_invalid() {
        return false;
    }
    let mut class = [0u16; 32];
    let n = unsafe { GetClassNameW(h, &mut class) } as usize;
    String::from_utf16_lossy(&class[..n.min(class.len())]) == "Progman"
}

/// Can `mods` + `vk` be registered right now? Registered on this thread and released at once
/// (held for microseconds; nothing pressed, nothing hooked).
pub fn chord_free(mods: HOT_KEY_MODIFIERS, vk: u32) -> bool {
    const PROBE_ID: i32 = 0xB0C0;
    unsafe {
        if RegisterHotKey(None, PROBE_ID, mods | MOD_NOREPEAT, vk).is_ok() {
            let _ = UnregisterHotKey(None, PROBE_ID);
            true
        } else {
            false
        }
    }
}

/// Explorer let go of the letters: Aroot holds them, or one of them is free.
fn released() -> bool {
    HELD.load(Ordering::Relaxed) || held_elsewhere() || LETTERS.chars().any(|c| chord_free(MOD_WIN, c as u32))
}

/// One of the letters the switch frees.
pub fn frees(vk: VIRTUAL_KEY) -> bool {
    LETTERS.chars().any(|c| c as u16 == vk.0)
}

// ---------------------------------------------------------------- command line

/// `aroot --takeover-probe [dir]`: which chords Windows lets Aroot register right now, plus the
/// switch's state. Safe any time: each chord is registered and released at once. Printed,
/// logged and written to `<dir>\takeover-probe.txt` (default: the shots folder).
pub fn probe(dir: &Path) -> String {
    let st = state();
    let cur = reg::read(ADVANCED, VALUE);
    let mut out = vec![
        format!("take over: {} (backup {}; {VALUE} = {})", st.name(), if written() { "present" } else { "none" }, text_of(&cur).map(|s| format!("\"{s}\"")).unwrap_or_else(|| "missing".into())),
        format!("Explorer is the shell: {}", explorer_is_shell()),
    ];
    if HELD.load(Ordering::Relaxed) || held_elsewhere() {
        out.push("the running Aroot holds the freed letters (they show as taken below)".into());
    }
    let mut chords: Vec<(String, HOT_KEY_MODIFIERS, u32)> = Vec::new();
    for c in ('A'..='Z').chain('0'..='9') {
        chords.push((format!("Win+{c}"), MOD_WIN, c as u32));
    }
    for (n, m, vk) in [
        ("Win+Space", MOD_WIN, VK_SPACE),
        ("Win+Tab", MOD_WIN, VK_TAB),
        ("Win+Esc", MOD_WIN, VK_ESCAPE),
        ("Win+,", MOD_WIN, VK_OEM_COMMA),
        ("Win+.", MOD_WIN, VK_OEM_PERIOD),
        ("Win (left, alone)", MOD_WIN, VK_LWIN),
        ("Win (right, alone)", MOD_WIN, VK_RWIN),
        ("Ctrl+Esc", MOD_CONTROL, VK_ESCAPE),
        ("Alt+Esc", MOD_ALT, VK_ESCAPE),
        ("Alt+Tab", MOD_ALT, VK_TAB),
        ("Alt+Space", MOD_ALT, VK_SPACE),
    ] {
        chords.push((n.into(), m, vk.0 as u32));
    }
    let mut free = Vec::new();
    let mut taken = Vec::new();
    for (n, m, vk) in &chords {
        if chord_free(*m, *vk) {
            free.push(n.clone());
        } else {
            taken.push(n.clone());
        }
    }
    out.push(format!("free ({}): {}", free.len(), free.join(", ")));
    out.push(format!("taken ({}): {}", taken.len(), taken.join(", ")));
    let ours: Vec<String> = LETTERS.chars().map(|c| format!("Win+{c}")).collect();
    out.push(format!("letters the switch frees: {}", ours.join(", ")));
    let text = out.join("\r\n");
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join("takeover-probe.txt"), &text);
    log(&format!("takeover probe: {}", out.join(" | ")));
    println!("{}", out.join("\n"));
    text
}

/// The config's switch follows a change made without the app (`--takeover`, `--restore-shell`).
fn save_switch(on: bool) {
    let mut c = crate::config::Config::load();
    if !c.is_unreadable() && c.takeover != on {
        c.takeover = on;
        c.save();
    }
}

/// `aroot --takeover on|off|status`. With Aroot running, on/off go to it (it keeps the config,
/// registers the letters and asks about signing out); otherwise they run here. Exit code 0 =
/// done, 1 = failed, 2 = unknown argument.
pub fn cli(arg: Option<&str>, running: Option<HWND>) -> i32 {
    let say = |s: &str| {
        log(&format!("--takeover: {s}"));
        println!("{s}");
    };
    let on = match arg.map(|a| a.to_ascii_lowercase()) {
        Some(a) if a == "on" => true,
        Some(a) if a == "off" => false,
        Some(a) if a == "status" => {
            let cur = reg::read(ADVANCED, VALUE);
            say(&format!("take over: {} ({VALUE} = {})", state().name(), text_of(&cur).map(|s| format!("\"{s}\"")).unwrap_or_else(|| "missing".into())));
            let w = parts_written();
            let cfg = crate::config::Config::load();
            let (_, why) = select_parts(cfg.takeover_quick_settings, cfg.takeover_notification_center, cfg.notify_takeover);
            for p in Part::ALL {
                say(&format!("  {}", part_text(p, w.has(p), part_state(p))));
            }
            if let Some(why) = why {
                say(&format!("  ({why})"));
            }
            return 0;
        }
        _ => {
            say("usage: aroot --takeover on|off|status");
            return 2;
        }
    };
    if let Some(h) = running {
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            // The sign-out alert may come to the front.
            let _ = AllowSetForegroundWindow(pid);
            let op = if on { super::OP_TAKEOVER_ON } else { super::OP_TAKEOVER_OFF };
            let _ = PostMessageW(Some(h), super::WM_APP_SHELL, WPARAM(op), LPARAM(0));
        }
        say(&format!("sent to the running Aroot: take over {}", if on { "on" } else { "off" }));
        return 0;
    }
    match set(on, parts_from(&crate::config::Config::load())) {
        Ok(st) => {
            save_switch(on);
            say(&format!("take over: {}", st.name()));
            0
        }
        Err(e) => {
            say(&format!("take over: {e}"));
            1
        }
    }
}

/// `--restore-shell` (the uninstaller runs it): the switch off, `DisabledHotkeys` as it was.
pub fn restore_cli(running: Option<HWND>) {
    if running.is_some() {
        cli(Some("off"), running);
        return;
    }
    match disable() {
        Ok(true) => {
            save_switch(false);
            log("--restore-shell: DisabledHotkeys and the takeover's policies restored (Windows' shortcuts and panels are back after the next sign-in)");
        }
        Ok(false) => {}
        Err(e) => log(&format!("--restore-shell: take over: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Registry::*;

    #[test]
    fn the_value_stays_short_and_has_no_dupes() {
        let (v, d) = build_value("", LETTERS);
        assert_eq!(v, LETTERS);
        assert!(d.is_empty());
        // The user's own characters stay first, each once; ours are not repeated.
        let (v, d) = build_value("XSSx", "SDA");
        assert_eq!(v, "XSxDA");
        assert!(d.is_empty());
        // Full: ours fill what is left, in order; the rest is reported.
        let own = "BCEFGHIJKLMOPRUVWXYZ0"; // 21
        let (v, d) = build_value(own, LETTERS);
        assert_eq!(v.chars().count(), MAX_CHARS);
        assert!(v.ends_with('S'));
        assert_eq!(d, "DANQT");
        for s in [String::new(), "ABCDEFGHIJKLMNOPQRSTUVWXYZ".to_string(), own.to_string()] {
            let (v, _) = build_value(&s, LETTERS);
            let mut seen = std::collections::HashSet::new();
            assert!(v.chars().all(|c| seen.insert(c)), "dupes in {v}");
        }
        assert!(LETTERS.chars().count() <= MAX_CHARS);
        assert!(LETTERS.chars().all(|c| c.is_ascii_uppercase()), "Explorer reads each character as a virtual key");
    }

    #[test]
    fn backup_text_round_trips() {
        let b = Backup {
            written: "SDANQT".into(),
            values: vec![
                Entry { key: ADVANCED.into(), name: VALUE.into(), data: Data::None },
                Entry { key: ADVANCED.into(), name: "HideIcons".into(), data: Data::Dword(1) },
                Entry { key: ADVANCED.into(), name: "TaskbarDa".into(), data: Data::Sz("x\"y".into()) },
            ],
            policies: vec![Entry { key: POLICY_KEY.into(), name: "DisableControlCenter".into(), data: Data::None }],
            created: vec![POLICY_KEY.into()],
            hotkeys_back: false,
        };
        assert_eq!(parse(&render(&b)), Some(b.clone()));
        let half = Backup { hotkeys_back: true, ..b.clone() };
        assert_eq!(parse(&render(&half)), Some(half));
        assert_eq!(parse("{\"version\":1,\"written\":\"S\",\"values\":[]}"), None, "no DisabledHotkeys entry: not a backup");
        let none = Backup { policies: Vec::new(), created: Vec::new(), ..b };
        assert_eq!(parse(&render(&none)), Some(none));
    }

    /// A backup as Aroot 1.x wrote it (no parts).
    const OLD: &str = "{\n  \"version\": 1,\n  \"written\": \"SDANQT\",\n  \"values\": [\n    {\"key\": \"K\", \"name\": \"DisabledHotkeys\", \"type\": \"none\", \"data\": null},\n    {\"key\": \"K\", \"name\": \"HideIcons\", \"type\": \"dword\", \"data\": 1}\n  ]\n}\n";

    #[test]
    fn an_old_backup_reads_with_no_parts() {
        let b = parse(OLD).expect("old format");
        assert_eq!(b.written, "SDANQT");
        assert!(b.policies.is_empty() && b.created.is_empty());
        assert_eq!(b.original().map(|e| &e.data), Some(&Data::None));
    }

    #[test]
    fn part_selection() {
        assert_eq!(select_parts(true, false, false), (Parts { quick_settings: true, notification_center: false }, None));
        assert_eq!(select_parts(true, true, false), (Parts { quick_settings: true, notification_center: true }, None));
        // The notification takeover reads Windows' toasts: the Notification Center part is refused.
        assert_eq!(select_parts(true, true, true), (Parts { quick_settings: true, notification_center: false }, Some(NC_REFUSED)));
        assert_eq!(select_parts(false, false, true), (Parts::default(), None));
        let d = crate::config::Config::default();
        assert!(!d.takeover_quick_settings && !d.takeover_notification_center, "both parts off by default (build 26300 keeps Win+A for Explorer)");
        for p in Part::ALL {
            assert!(LETTERS.contains(p.letter()), "{p:?}: its letter must be in DisabledHotkeys too");
        }
    }

    #[test]
    fn states() {
        assert_eq!(classify(false, true, false), State::Off);
        assert_eq!(classify(true, true, false), State::Pending);
        assert_eq!(classify(true, true, true), State::On);
        // Off again, Explorer still runs with the letters freed: sign out.
        assert_eq!(classify(false, true, true), State::Pending);
        // No Explorer shell (shell mode): free chords say nothing.
        assert_eq!(classify(false, false, true), State::Off);
        assert_eq!(classify(true, false, true), State::Pending);
    }

    /// A temporary key under HKCU\Software\Aroot-test (deleted afterwards); the user's own
    /// Explorer values are never touched.
    struct TempKey(String);

    impl TempKey {
        fn new(tag: &str) -> TempKey {
            TempKey(format!("Software\\Aroot-test\\takeover-{tag}-{}", std::process::id()))
        }
    }

    impl Drop for TempKey {
        fn drop(&mut self) {
            let k = crate::util::wide(&self.0);
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()));
                let parent = crate::util::wide("Software\\Aroot-test");
                // Only removed when empty (another test may still use it).
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(parent.as_ptr()));
            }
        }
    }

    fn temp_file(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("aroot-takeover-{tag}-{}.json", std::process::id()))
    }

    #[test]
    fn restore_deletes_a_value_that_was_missing() {
        let key = TempKey::new("missing");
        let path = temp_file("missing");
        let _ = std::fs::remove_file(&path);
        // The key exists (Explorer's always does), the value not.
        assert!(reg::write(&Entry { key: key.0.clone(), name: "HideIcons".into(), data: Data::Dword(1) }));
        assert_eq!(enable_at(&key.0, &key.0, &path, Parts::default()), Ok(LETTERS.to_string()));
        assert_eq!(reg::read(&key.0, VALUE), Data::Sz(LETTERS.into()));
        let b = load(&path).unwrap().expect("backup written");
        assert_eq!(b.original().map(|e| &e.data), Some(&Data::None));
        assert!(b.values.iter().any(|e| e.name == "HideIcons" && e.data == Data::Dword(1)), "recorded");
        // Again: nothing new, same value.
        assert_eq!(enable_at(&key.0, &key.0, &path, Parts::default()), Ok(LETTERS.to_string()));
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::None);
        assert_eq!(reg::read(&key.0, "HideIcons"), Data::Dword(1), "recorded values are left alone");
        assert!(!path.exists());
        assert_eq!(disable_at(&key.0, &path), Ok(false));
    }

    #[test]
    fn restore_puts_back_a_value_that_was_there() {
        let key = TempKey::new("present");
        let path = temp_file("present");
        let _ = std::fs::remove_file(&path);
        assert!(reg::write(&Entry { key: key.0.clone(), name: VALUE.into(), data: Data::ExpandSz("XS".into()) }));
        let v = enable_at(&key.0, &key.0, &path, Parts::default()).expect("enabled");
        assert_eq!(v, "XSDANQT");
        assert_eq!(reg::read(&key.0, VALUE), Data::Sz(v.clone()));
        // Someone removed it: enabling again writes it back.
        assert!(reg::write(&Entry { key: key.0.clone(), name: VALUE.into(), data: Data::None }));
        assert_eq!(enable_at(&key.0, &key.0, &path, Parts::default()), Ok(v));
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::ExpandSz("XS".into()), "same type and text as before");
    }

    #[test]
    fn what_the_start_does() {
        use AtStart::*;
        // config.ini and the registry disagree: the registry follows, whatever is left behind.
        assert_eq!(at_start(true, false, false, false), Switch);
        assert_eq!(at_start(true, false, true, true), Switch);
        assert_eq!(at_start(false, true, false, true), Switch);
        // On: only the parts may differ.
        assert_eq!(at_start(true, true, false, false), Parts);
        assert_eq!(at_start(true, true, false, true), Nothing);
        // Off: a part an earlier turn-off couldn't put back is tried again.
        assert_eq!(at_start(false, false, true, true), Leftover);
        assert_eq!(at_start(false, false, false, true), Nothing);
    }

    /// The leftover part was put back by someone else meanwhile: done, and the backup goes.
    #[test]
    fn a_leftover_already_as_before_is_done() {
        let key = TempKey::new("left");
        let pkey = format!("{}\\Policies", key.0);
        let path = temp_file("left");
        let b = Backup {
            written: LETTERS.into(),
            values: vec![Entry { key: key.0.clone(), name: VALUE.into(), data: Data::None }],
            policies: vec![Entry { key: pkey.clone(), name: "DisableControlCenter".into(), data: Data::None }],
            created: vec![pkey.clone()],
            hotkeys_back: true,
        };
        std::fs::write(&path, render(&b)).unwrap();
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert!(!key_exists(&pkey), "nothing is created on the way");
        assert!(!path.exists());
    }

    #[test]
    fn an_unreadable_backup_is_never_overwritten() {
        let key = TempKey::new("broken");
        let path = temp_file("broken");
        std::fs::write(&path, "not json").unwrap();
        assert!(enable_at(&key.0, &key.0, &path, Parts::default()).is_err());
        assert!(disable_at(&key.0, &path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
        assert_eq!(reg::read(&key.0, VALUE), Data::None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn parts_round_trip_and_leave_nothing_behind() {
        let key = TempKey::new("parts");
        let pkey = format!("{}\\Policies", key.0);
        let path = temp_file("parts");
        let _ = std::fs::remove_file(&path);
        assert!(reg::write(&Entry { key: key.0.clone(), name: "HideIcons".into(), data: Data::Dword(0) }));
        let qs = Parts { quick_settings: true, notification_center: false };
        assert_eq!(enable_at(&key.0, &pkey, &path, qs), Ok(LETTERS.to_string()));
        assert_eq!(reg::read(&pkey, "DisableControlCenter"), Data::Dword(1));
        assert_eq!(reg::read(&pkey, "DisableNotificationCenter"), Data::None);
        let b = load(&path).unwrap().unwrap();
        assert_eq!(b.created, vec![pkey.clone()], "Aroot made the policy key");
        // Both parts, then Quick Settings only again: the Notification Center value goes.
        assert!(enable_at(&key.0, &pkey, &path, Parts { quick_settings: true, notification_center: true }).is_ok());
        assert_eq!(reg::read(&pkey, "DisableNotificationCenter"), Data::Dword(1));
        assert!(enable_at(&key.0, &pkey, &path, qs).is_ok());
        assert_eq!(reg::read(&pkey, "DisableNotificationCenter"), Data::None);
        assert_eq!(reg::read(&pkey, "DisableControlCenter"), Data::Dword(1));
        // Off: everything as before, the policy key gone again.
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::None);
        assert!(!key_exists(&pkey), "the key Aroot created is removed");
        assert!(!path.exists());
    }

    /// A turn-off that put `DisabledHotkeys` back but not a part: from then on the value is the
    /// user's, whatever happens to the part.
    #[test]
    fn a_half_done_turn_off_leaves_the_hotkeys_alone() {
        let key = TempKey::new("half");
        let pkey = format!("{}\\Policies", key.0);
        let path = temp_file("half");
        let half = || {
            let b = Backup {
                written: LETTERS.into(),
                values: vec![Entry { key: key.0.clone(), name: VALUE.into(), data: Data::None }],
                policies: vec![Entry { key: pkey.clone(), name: "DisableControlCenter".into(), data: Data::None }],
                created: vec![pkey.clone()],
                hotkeys_back: true,
            };
            std::fs::write(&path, render(&b)).unwrap();
            assert!(reg::write(&Entry { key: pkey.clone(), name: "DisableControlCenter".into(), data: Data::Dword(1) }));
            // The user's own value, set after the hotkeys came back.
            assert!(reg::write(&Entry { key: key.0.clone(), name: VALUE.into(), data: Data::Sz("X".into()) }));
        };
        // Off again: only the part is restored.
        half();
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::Sz("X".into()));
        assert!(!key_exists(&pkey) && !path.exists());
        // On again: their value is the original now, and comes back at the next turn-off.
        half();
        assert_eq!(enable_at(&key.0, &pkey, &path, Parts::default()), Ok("XSDANQT".to_string()));
        assert_eq!(reg::read(&key.0, VALUE), Data::Sz("XSDANQT".into()));
        assert!(!load(&path).unwrap().unwrap().hotkeys_back);
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::Sz("X".into()));
    }

    #[test]
    fn a_policy_that_was_there_goes_back() {
        let key = TempKey::new("policy");
        let pkey = format!("{}\\Policies", key.0);
        let path = temp_file("policy");
        let _ = std::fs::remove_file(&path);
        assert!(reg::write(&Entry { key: pkey.clone(), name: "DisableNotificationCenter".into(), data: Data::Dword(0) }));
        assert!(reg::write(&Entry { key: pkey.clone(), name: "Other".into(), data: Data::Dword(7) }));
        assert!(enable_at(&key.0, &pkey, &path, Parts { quick_settings: true, notification_center: true }).is_ok());
        assert!(load(&path).unwrap().unwrap().created.is_empty(), "the key was there");
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&pkey, "DisableNotificationCenter"), Data::Dword(0));
        assert_eq!(reg::read(&pkey, "DisableControlCenter"), Data::None);
        assert_eq!(reg::read(&pkey, "Other"), Data::Dword(7));
    }

    #[test]
    fn an_old_backup_still_restores() {
        let key = TempKey::new("old");
        let path = temp_file("old");
        std::fs::write(&path, OLD.replace("\"K\"", &format!("\"{}\"", key.0.replace('\\', "\\\\")))).unwrap();
        assert!(reg::write(&Entry { key: key.0.clone(), name: VALUE.into(), data: Data::Sz(LETTERS.into()) }));
        // Turning the switch on again with an old backup adds the parts to it.
        let pkey = format!("{}\\Policies", key.0);
        assert!(enable_at(&key.0, &pkey, &path, Parts { quick_settings: true, notification_center: false }).is_ok());
        assert_eq!(reg::read(&pkey, "DisableControlCenter"), Data::Dword(1));
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::None);
        assert!(!key_exists(&pkey));
        // And restored straight from the old format.
        std::fs::write(&path, OLD.replace("\"K\"", &format!("\"{}\"", key.0.replace('\\', "\\\\")))).unwrap();
        assert!(reg::write(&Entry { key: key.0.clone(), name: VALUE.into(), data: Data::Sz(LETTERS.into()) }));
        assert_eq!(disable_at(&key.0, &path), Ok(true));
        assert_eq!(reg::read(&key.0, VALUE), Data::None);
        assert!(!path.exists());
    }
}
