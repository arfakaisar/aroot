//! Daily-workflow features (ADR-007).
//!
//! - **Projects**: project folders from workflow.ini (Spotlight, menus): terminal, vault, Explorer.
//! - **Calendar dates**: upcoming dates from the "Tanggal penting" table of a Markdown note, shown
//!   in aroot's own calendar panel (clock click) plus a small dot next to the clock.
//! - **Quick Capture**: a hotkey opens a one-line input that appends to a vault inbox.
//! - **Status items / UI hide / focus**: small CLI for scripts and remote (phone) sessions.
//! - **Local extensions** ([`ext`]): optional, machine-local modules that aren't published.
//!
//! Everything is event-driven (no polling, nothing runs while idle). Settings live in their own
//! file, `%APPDATA%\aroot\workflow.ini`, so they never collide with `config.ini`.
//!
//! The app integrates through [`Workflow`]: it owns a hidden message window ("arootWorkflow")
//! that receives IPC (`WM_COPYDATA`) and the capture hotkey, and posts [`WM_APP_WORKFLOW`] to the
//! app's control window whenever there is something for the app to apply ([`Workflow::drain`]).

pub mod capture;
pub mod ext;
pub mod ipc;
pub mod projects;
pub mod settings;
pub mod tasks;
pub mod timer;
pub mod today;
pub mod winfind;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;

use crate::ui::menu::MenuItem;
use settings::Settings;

/// Posted to the app's control window: workflow events are queued (call [`Workflow::drain`]).
pub const WM_APP_WORKFLOW: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 50;
/// One-shot timer (on the control window) that brings the UI back after `ui-hide`.
pub const TIMER_UI_SHOW: usize = 50;

// ---- menu commands (all >= CMD_BASE are routed to `Workflow::command`)
pub const CMD_BASE: u32 = 5000;
const CMD_P_OPEN: u32 = 5005;
const CMD_P_VAULT: u32 = 5006;
const CMD_P_STUDIO: u32 = 5007;
const CMD_P_EXPLORER: u32 = 5008;
const CMD_P_PLAIN: u32 = 5009;
const CMD_CAPTURE: u32 = 5010;
/// Open workflow.ini (also from the calendar without a dates note).
pub const CMD_SETTINGS: u32 = 5012;
/// Open the dates note (used by the calendar panel's "Upcoming" rows).
pub const CMD_TODAY_OPEN: u32 = 5013;
const CMD_STATUS_CLEAR: u32 = 5014;

/// What a menu bar extra stands for (the app maps a click on it to [`Workflow::menu`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtraKind {
    /// The local extension's item ([`ext`]).
    Ext,
    Status,
}

/// One extra item in the menu bar (drawn right-to-left before the battery).
#[derive(Clone, Debug)]
pub struct Extra {
    pub kind: ExtraKind,
    pub text: String,
    /// A small coloured dot before the text (r, g, b).
    pub dot: Option<(f32, f32, f32)>,
    /// The whole text, when `text` is cut (the item's tooltip).
    pub full: Option<String>,
}

/// An upcoming date for the calendar panel.
#[derive(Clone, Debug, PartialEq)]
pub struct CalEvent {
    /// Days since 1970-01-01.
    pub day: i64,
    /// "6 Dec" / "Jan 2027".
    pub label: String,
    pub what: String,
    /// Days from today.
    pub days: i64,
    /// Only month + year known (not marked in the grid).
    pub approx: bool,
}

/// Something only the app can do; returned by [`Workflow::drain`] and [`Workflow::command`].
pub enum Action {
    /// Menu bar content changed: re-read `bar_extras` and redraw.
    Redraw,
    /// Bring a window to the front.
    Focus(HWND),
    /// Bring a window to the front, then let the extension finish (e.g. select a terminal tab
    /// with this title): [`ext::after_focus`].
    #[cfg_attr(not(aroot_local), allow(dead_code))] // used by local extensions
    FocusTab(HWND, String),
    /// Hide dock + menu bar (and release their reserved space) for this many seconds.
    HideUi(u32),
    /// Open Quick Capture (or close it).
    Capture,
    /// Show a notification (`--notify`): title, body, the app or script it came from.
    Notify { title: String, body: String, app: String },
    /// Start a timer of this many milliseconds, or cancel it (`--timer`, Spotlight).
    Timer(Option<u64>),
}

pub struct Workflow {
    win: HWND,
    pub settings: Settings,
    ext: ext::Ext,
    status: StatusItems,
    today: today::Today,
    game_mode: bool,
    /// Project list shown by the last Projects menu (indices in menu data refer to it).
    projects: Vec<projects::Project>,
    /// The last folder scan, reused while the folders are unchanged.
    project_cache: projects::Cache,
}

/// Longest text of the status item in the bar (characters, HIG: keep extras short); its menu
/// lists every text in full.
const STATUS_CHARS: usize = 24;

/// `text` as the bar shows it, and the whole of it when that is cut.
fn bar_text(text: String) -> (String, Option<String>) {
    if text.chars().count() <= STATUS_CHARS {
        return (text, None);
    }
    let cut: String = text.chars().take(STATUS_CHARS - 1).collect();
    (format!("{}…", cut.trim_end_matches([' ', '·'])), Some(text))
}

/// Most status items shown at once (any process can add one): the oldest goes first.
const STATUS_MAX: usize = 16;

/// Status items by id: text, expiry, and when it was set (a counter, for dropping the oldest).
#[derive(Default)]
struct StatusItems {
    items: HashMap<String, (String, Instant, u64)>,
    seq: u64,
}

impl StatusItems {
    /// Set (or with empty text remove) one item.
    fn set(&mut self, id: String, text: String, ttl: u64, now: Instant) {
        if text.is_empty() {
            self.items.remove(&id);
            return;
        }
        let ttl = ttl.clamp(ipc::STATUS_TTL_MIN, ipc::STATUS_TTL_MAX);
        let until = now.checked_add(Duration::from_secs(ttl)).unwrap_or(now + Duration::from_secs(ipc::STATUS_TTL_MIN));
        self.seq += 1;
        self.items.insert(id, (text, until, self.seq));
        while self.items.len() > STATUS_MAX {
            let Some(oldest) = self.items.iter().min_by_key(|(_, (_, _, s))| *s).map(|(k, _)| k.clone()) else { break };
            self.items.remove(&oldest);
        }
    }

    /// Sorted by id (stable order in the bar and the menu).
    fn sorted(&self) -> Vec<(&String, &String)> {
        let mut v: Vec<_> = self.items.iter().map(|(id, (t, _, _))| (id, t)).collect();
        v.sort_by(|a, b| a.0.cmp(b.0));
        v
    }
}

/// "Quick Capture…" in the Workflow menu. A shortcut that another app has (or that isn't one)
/// isn't offered: the row says so (HIG 37).
pub(crate) fn capture_item(shortcut: &str, unavailable: bool) -> MenuItem {
    let it = MenuItem::new("Quick Capture…", CMD_CAPTURE);
    if unavailable {
        it.detail("Shortcut unavailable")
    } else {
        it.key(shortcut)
    }
}

impl Workflow {
    /// `ctrl` = the app's control window (receives `WM_APP_WORKFLOW`).
    // Unit struct in the public build, real state in a local one.
    #[allow(clippy::default_constructed_unit_structs)]
    pub fn new(ctrl: HWND) -> Workflow {
        let settings = Settings::load();
        let win = ipc::create_window(ctrl);
        capture::configure(&settings, win);
        capture::register_hotkey(win);
        let mut today = today::Today::default();
        today.refresh(&settings);
        Workflow {
            win,
            settings,
            ext: ext::Ext::default(),
            status: StatusItems::default(),
            today,
            game_mode: false,
            projects: Vec::new(),
            project_cache: projects::Cache::default(),
        }
    }

    /// Re-read workflow.ini when it changed on disk.
    fn reload_settings(&mut self) {
        if self.settings.changed_on_disk() {
            self.settings = Settings::load();
            capture::configure(&self.settings, self.win);
            if !self.game_mode {
                capture::register_hotkey(self.win);
            }
            self.today.refresh(&self.settings);
        }
    }

    /// Apply queued IPC events. Called on `WM_APP_WORKFLOW`.
    pub fn drain(&mut self) -> Vec<Action> {
        // workflow.ini edits apply to the very next event (one cheap mtime check).
        self.reload_settings();
        let mut acts = Vec::new();
        for ev in ipc::take_events() {
            match ev {
                ipc::Event::Ext(fields) => {
                    if self.ext.apply(&fields, &self.settings, self.game_mode) {
                        acts.push(Action::Redraw);
                    }
                }
                ipc::Event::Status { id, text, ttl } => {
                    self.status.set(id, text, ttl, Instant::now());
                    acts.push(Action::Redraw);
                }
                ipc::Event::Focus(h) => acts.push(Action::Focus(h)),
                ipc::Event::HideUi(secs) => acts.push(Action::HideUi(secs.clamp(1, 600))),
                ipc::Event::Notify { title, body, app } => acts.push(Action::Notify { title, body, app }),
                ipc::Event::Timer(ms) => acts.push(Action::Timer(ms)),
                ipc::Event::Capture => {
                    if !self.game_mode {
                        acts.push(Action::Capture);
                    }
                }
            }
        }
        acts
    }

    /// Game mode: no hotkey, no flashing.
    pub fn set_game_mode(&mut self, on: bool) {
        self.game_mode = on;
        if on {
            capture::unregister_hotkey(self.win);
            capture::hide();
        } else {
            capture::register_hotkey(self.win);
        }
    }

    /// Once per minute (the clock tick): expire status items, re-read the dates. true = redraw.
    pub fn minute_tick(&mut self) -> bool {
        let now = Instant::now();
        let before = self.status.items.len();
        self.status.items.retain(|_, (_, exp, _)| *exp > now);
        let mut changed = self.status.items.len() != before;
        self.reload_settings();
        changed |= self.today.refresh(&self.settings);
        changed |= self.ext.prune();
        changed
    }

    /// Upcoming dates for the calendar panel (re-read if the note changed).
    pub fn calendar_events(&mut self) -> Vec<CalEvent> {
        self.reload_settings();
        self.today.refresh(&self.settings);
        self.today.events()
    }

    /// The dot next to the clock: Some(true) = a date ≤ 2 days away (orange), Some(false) = one
    /// within `today_days` (quiet), None = nothing soon.
    pub fn clock_dot(&self) -> Option<bool> {
        self.today.clock_dot(&self.settings)
    }

    /// The menu bar extras, left to right.
    pub fn bar_extras(&self) -> Vec<Extra> {
        let mut v = Vec::new();
        let items = self.status.sorted();
        if !items.is_empty() {
            let text = items.iter().map(|(_, t)| t.as_str()).collect::<Vec<_>>().join("  ·  ");
            let (text, full) = bar_text(text);
            v.push(Extra { kind: ExtraKind::Status, text, dot: None, full });
        }
        if let Some((text, dot)) = self.ext.bar_item(&self.settings) {
            v.push(Extra { kind: ExtraKind::Ext, text, dot, full: None });
        }
        v
    }

    /// The menu for a click on an extra.
    pub fn menu(&mut self, kind: ExtraKind) -> Vec<MenuItem> {
        self.reload_settings();
        match kind {
            ExtraKind::Ext => {
                let projects = self.projects_menu();
                let hk = self.settings.capture_hotkey_label();
                // (Another app may have let go of it since.)
                if !self.game_mode {
                    capture::register_hotkey(self.win);
                }
                let tail = vec![
                    capture_item(&hk, !hk.is_empty() && !capture::hotkey_works()),
                    MenuItem::sep(),
                    MenuItem::new("Workflow Settings…", CMD_SETTINGS),
                ];
                self.ext.menu(projects, tail)
            }
            ExtraKind::Status => {
                let mut v = vec![MenuItem::header("Status")];
                v.extend(self.status.sorted().into_iter().map(|(id, t)| MenuItem::new(t.clone(), 0).detail(id.clone()).enabled(false)));
                v.push(MenuItem::sep());
                v.push(MenuItem::new("Clear Status Items", CMD_STATUS_CLEAR));
                v
            }
        }
    }

    /// The project list (a one-level submenu). Choosing a project opens it ([`projects::open`]);
    /// with Alt held a row opens a plain terminal. Per-project extras (vault, Studio) belong in
    /// a Projects panel (HIG note P2).
    fn projects_menu(&mut self) -> Vec<MenuItem> {
        self.projects = self.project_cache.scan(&self.settings);
        let mut v = Vec::new();
        if self.projects.is_empty() {
            v.push(MenuItem::new("No Projects", 0).enabled(false).detail("Add project_root= to workflow.ini"));
        }
        for (i, p) in self.projects.iter().enumerate() {
            v.push(
                MenuItem::new(p.name.clone(), CMD_P_OPEN)
                    .detail(p.branch.clone().unwrap_or_default())
                    .data(i as isize)
                    .alt(MenuItem::new(format!("Open Terminal in {}", p.name), CMD_P_PLAIN).data(i as isize)),
            );
        }
        v
    }

    /// A workflow menu command (cmd >= CMD_BASE). `data` = the item's payload.
    pub fn command(&mut self, cmd: u32, data: isize) -> Vec<Action> {
        self.reload_settings();
        let d = data.max(0) as usize;
        match cmd {
            c if c >= ext::CMD_EXT_BASE => return self.ext.command(c, d),
            CMD_P_OPEN => {
                if let Some(p) = self.projects.get(d) {
                    projects::open(p, &self.settings);
                }
            }
            CMD_P_PLAIN => {
                if let Some(p) = self.projects.get(d) {
                    projects::open_terminal(p);
                }
            }
            CMD_P_VAULT => {
                if let Some(v) = self.projects.get(d).and_then(|p| p.vault.clone()) {
                    projects::open_vault(&v);
                }
            }
            CMD_P_STUDIO => {
                if let Some(place) = self.projects.get(d / 16).and_then(|p| p.places.get(d % 16)) {
                    crate::system::shell::open_async(place, None);
                }
            }
            CMD_P_EXPLORER => {
                if let Some(p) = self.projects.get(d) {
                    crate::system::shell::open_async(&p.path, None);
                }
            }
            CMD_CAPTURE => {
                if !self.game_mode {
                    return vec![Action::Capture];
                }
            }
            CMD_SETTINGS => {
                settings::ensure_file();
                crate::system::shell::open_async(&settings::path().to_string_lossy(), None);
            }
            CMD_TODAY_OPEN => {
                // One date of the calendar (`today::pick`), else the note itself.
                if !today::open_picked() && !self.settings.today_file.is_empty() {
                    projects::open_note(&self.settings.today_file);
                }
            }
            CMD_STATUS_CLEAR => {
                self.status.items.clear();
                return vec![Action::Redraw];
            }
            _ => {}
        }
        Vec::new()
    }

    pub fn cleanup(&mut self) {
        capture::unregister_hotkey(self.win);
        capture::hide();
        capture::flush();
        ipc::destroy_window(self.win);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_status_is_cut_in_the_bar_and_whole_in_its_tip() {
        assert_eq!(bar_text("Build ok".into()), ("Build ok".into(), None));
        let whole = "Build ok  ·  Tests 12/40  ·  Deploy waiting";
        let (cut, full) = bar_text(whole.into());
        assert_eq!(cut, "Build ok  ·  Tests 12/4…");
        assert_eq!(full.as_deref(), Some(whole));
        // Not in the middle of a separator.
        assert_eq!(bar_text("Twenty-one characters  ·  x".into()).0, "Twenty-one characters…");
    }

    #[test]
    fn status_items_are_capped_and_never_overflow() {
        let now = Instant::now();
        let mut s = StatusItems::default();
        s.set("a".into(), "x".into(), u64::MAX, now);
        assert!(s.items["a"].1 <= now + Duration::from_secs(ipc::STATUS_TTL_MAX));
        for i in 0..40 {
            s.set(format!("id{i:02}"), "t".into(), 60, now);
        }
        assert_eq!(s.items.len(), STATUS_MAX);
        // The oldest went first ("a", then id00 ...); the newest are kept.
        assert!(!s.items.contains_key("a") && !s.items.contains_key("id00"));
        assert!(s.items.contains_key("id39") && s.items.contains_key("id24"));
        s.set("id39".into(), String::new(), 60, now);
        assert!(!s.items.contains_key("id39"));
    }
}
