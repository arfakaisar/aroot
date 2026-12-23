//! Shell mode (ADR-022, `crate::shell`) wired into the app: ready signal and crash counter,
//! startup items, work area, Win+ keys, Show Desktop, the Settings switch and the way back to
//! Explorer. In companion mode every entry point returns at once and nothing here runs, except
//! "Take over Windows" (ADR-023): the Win+ letters Explorer let go of, the optional lone Win key,
//! and the switch itself (`set_takeover`).

use super::*;
use crate::shell::hotkeys::WinKey;
use crate::shell::takeover;

/// Apple menu, shell mode: Restart with Explorer… / Quit Aroot (Explorer takes over).
pub(super) const CMD_RESTART_EXPLORER: u32 = 270;
pub(super) const CMD_SHELL_QUIT: u32 = 271;

/// 60 s after ready: the start counts as good (crash counter cleared). One-shot.
const TIMER_SHELL_HEALTHY: usize = 70;
/// A few seconds after ready: the login items start (once per logon). One-shot.
const TIMER_SHELL_STARTUP: usize = 71;
/// While Win is held after a lone-Win report: is it up again? (50 ms, only while held.)
const TIMER_SHELL_WIN: usize = 72;
/// Explorer restarted (TaskbarCreated): a moment later (Explorer has registered its own keys by
/// then), try the freed Win+ letters again. One-shot.
const TIMER_TAKEOVER_RETRY: usize = 73;

thread_local! {
    /// Lone Win: when it went down, and whether another key came with it.
    static WIN: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
    /// Show Desktop minimized these (front to back): Win+D again brings them back.
    static DESKTOP_SHOWN: RefCell<Vec<Cleared>> = const { RefCell::new(Vec::new()) };
    /// The last time Spotlight was toggled by the Win key (the hotkey and the taskman request
    /// can both report one press).
    static LAST_WIN_SPOT: Cell<Option<Instant>> = const { Cell::new(None) };
    /// "Take over Windows" changes sent to the worker and not finished yet.
    static TAKEOVER_JOBS: Cell<u32> = const { Cell::new(0) };
}

/// "Take over Windows" changes, in the order asked: a part may need the elevated helper (a UAC
/// prompt), which must never wait on the UI thread. Each ends with `OP_TAKEOVER_DONE`.
static TAKEOVER_LANE: crate::system::Serial = crate::system::Serial::new("aroot-takeover-switch", true);

/// `OP_TAKEOVER_DONE`'s lParam bits.
const DONE_OK: isize = 1;
/// The switch itself was turned (`set_takeover`), not only its parts.
const DONE_SWITCH: isize = 2;
const DONE_ON: isize = 4;
/// Ask about signing out when this part is pending (`set_takeover_part`): Quick Settings,
/// Notification Center.
const DONE_ASK_QS: isize = 8;
const DONE_ASK_NC: isize = 16;

/// Tells the app that one takeover change ended, exactly once and whatever became of its job:
/// one that never ran (no thread could be started) or died half way counts as failed, so
/// `TAKEOVER_JOBS` always comes back to 0.
struct Ended<F: Fn(isize)> {
    flags: isize,
    tell: F,
}

impl<F: Fn(isize)> Drop for Ended<F> {
    fn drop(&mut self) {
        (self.tell)(self.flags);
    }
}

pub(super) fn is_shell_cmd(cmd: u32) -> bool {
    matches!(cmd, CMD_RESTART_EXPLORER | CMD_SHELL_QUIT)
}

pub(super) fn is_shell_timer(id: usize) -> bool {
    matches!(id, TIMER_SHELL_HEALTHY | TIMER_SHELL_STARTUP | TIMER_SHELL_WIN | TIMER_TAKEOVER_RETRY)
}

/// A window Show Desktop asked to minimize. `went` = it did: one that never does (it refuses, or
/// hangs) stays on screen without the user having brought it back.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cleared {
    h: isize,
    went: bool,
}

/// What Win+D does, in the order to do it.
#[derive(Debug, PartialEq)]
enum DesktopStep {
    Restore(Vec<isize>),
    Minimize(Vec<isize>),
}

/// `up` = the app windows on screen now, front first; `saved` = what the last Win+D put away,
/// front first; `away` = is it still minimized? The step, and what to remember.
fn desktop_step(up: &[isize], saved: &[Cleared], away: impl Fn(isize) -> bool) -> (DesktopStep, Vec<Cleared>) {
    let stuck = |h: isize| saved.iter().any(|c| c.h == h && !c.went);
    let mut new: Vec<isize> = up.iter().copied().filter(|&h| !stuck(h)).collect();
    let mut back: Vec<isize> = saved.iter().map(|c| c.h).filter(|&h| away(h)).collect();
    if new.is_empty() && !back.is_empty() {
        back.reverse();
        return (DesktopStep::Restore(back), Vec::new());
    }
    if new.is_empty() {
        // Only windows that stayed last time: asked once more.
        new = up.to_vec();
        return (DesktopStep::Minimize(new.clone()), new.into_iter().map(|h| Cleared { h, went: false }).collect());
    }
    let keep = new.iter().map(|&h| Cleared { h, went: false }).chain(saved.iter().copied().filter(|c| !c.went && up.contains(&c.h))).collect();
    (DesktopStep::Minimize(new), keep)
}

impl App {
    /// End of `App::new` (windows up): tell the sign-in screen, start the crash-counter clock and
    /// the login items, set the work area.
    pub(super) fn shell_ready(&mut self) {
        self.takeover_startup();
        if !crate::shell::is_shell() {
            return;
        }
        crate::shell::services::signal_ready();
        self.one_shot(TIMER_SHELL_HEALTHY, 60_000);
        // Not when Aroot restarts itself: Winlogon's start already ran them.
        if !std::env::args().any(|a| a == "--restarted") {
            self.one_shot(TIMER_SHELL_STARTUP, 3000);
        }
        self.shell_work_area();
    }

    /// Shell mode: the work area (no AppBar host does it) and the tray host's rect. Called with
    /// every AppBar placement (layout, display change, Dock mode).
    pub(super) fn shell_work_area(&self) {
        if !crate::shell::is_shell() || self.game_mode {
            return;
        }
        let top = if self.ui_hidden { 0 } else { self.bar.as_ref().map(|b| b.h).unwrap_or(0) };
        let bottom = if self.ui_hidden || self.cfg.dock_mode != DockMode::Always { 0 } else { self.dock.geo.reserve() };
        let mut others: Vec<(RECT, i32, i32)> = self.bars.iter().filter(|_| !self.ui_hidden).map(|e| (e.mon, e.bar.h, 0)).collect();
        // The Dock on a display of its own takes its room there.
        let bottom = match self.dock_own {
            Some((mon, _)) => {
                match others.iter_mut().find(|o| o.0 == mon) {
                    Some(o) => o.2 = bottom,
                    None => others.push((mon, 0, bottom)),
                }
                0
            }
            None => bottom,
        };
        crate::shell::services::apply_work_area(top, bottom, &others);
        self.shell_tray_rects();
    }

    /// Shell mode: where the tray icons are (icon-rect answers) and the host's rect.
    pub(super) fn shell_tray_rects(&self) {
        if !crate::shell::is_shell() {
            return;
        }
        let Some(b) = &self.bar else { return };
        let (area, icons) = b.tray_rects();
        let host = RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h };
        if crate::shell::tray::set_rects(host, area, icons) {
            crate::system::tray::place();
        }
    }

    /// Quit / log-off: minimized windows, work area and the shell window as before.
    pub(super) fn shell_cleanup(&mut self) {
        crate::shell::services::stop();
    }

    /// Register or release the Win+ keys (with Aroot's other hotkeys; off in game mode). Companion
    /// mode: the letters "Take over Windows" freed and, behind `win_key_spotlight`, the lone Win key.
    pub(super) fn shell_hotkeys(&self, on: bool) {
        crate::shell::hotkeys::register(self.dock.fg, on);
        crate::shell::hotkeys::register_companion(self.dock.fg, on, takeover::written(), self.cfg.win_key_spotlight);
        if !on {
            WIN.with(|w| w.set(None));
        }
    }

    pub(super) fn shell_timer(&mut self, id: usize) {
        self.kill(id);
        match id {
            TIMER_SHELL_HEALTHY => crate::shell::mark_healthy(),
            // In game mode leaving it registers everything again.
            TIMER_TAKEOVER_RETRY if !self.game_mode => self.shell_hotkeys(true),
            // Never while a game is in front: once it is gone.
            TIMER_SHELL_STARTUP if self.game_mode => self.one_shot(TIMER_SHELL_STARTUP, 5000),
            TIMER_SHELL_STARTUP if crate::shell::other_shell_windows() => {
                // `--shell` beside Explorer (a test): Explorer already started the login items.
                log("startup items: another shell runs; not started");
            }
            TIMER_SHELL_STARTUP => crate::shell::startup::run_at_logon(self.cfg.games.clone(), self.cfg.is_unreadable()),
            TIMER_SHELL_WIN => {
                let Some((t, other)) = WIN.with(|w| w.get()) else { return };
                let other = other || crate::shell::hotkeys::other_key_down();
                if crate::shell::hotkeys::win_down() {
                    if t.elapsed() < Duration::from_secs(5) {
                        WIN.with(|w| w.set(Some((t, other))));
                        self.one_shot(TIMER_SHELL_WIN, 50);
                    } else {
                        WIN.with(|w| w.set(None));
                    }
                    return;
                }
                WIN.with(|w| w.set(None));
                if !other && !self.game_mode {
                    self.win_spotlight();
                }
            }
            _ => {}
        }
    }

    /// Spotlight from the Win key (debounced: two reports of one press toggle once).
    fn win_spotlight(&mut self) {
        let recent = LAST_WIN_SPOT.with(|l| l.get()).is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if recent {
            return;
        }
        LAST_WIN_SPOT.with(|l| l.set(Some(Instant::now())));
        self.toggle_spotlight();
    }

    /// A Win+ key. false = not one of ours.
    pub(super) fn shell_hotkey(&mut self, id: i32) -> bool {
        let Some(k) = crate::shell::hotkeys::action(id) else { return false };
        if self.game_mode {
            return true;
        }
        if k != WinKey::Lone {
            // Win+<key>: the lone-Win press it started is not a lone one.
            WIN.with(|w| {
                if let Some((t, _)) = w.get() {
                    w.set(Some((t, true)));
                }
            });
        }
        match k {
            WinKey::Lone => {
                if WIN.with(|w| w.get()).is_none() {
                    WIN.with(|w| w.set(Some((Instant::now(), false))));
                    self.one_shot(TIMER_SHELL_WIN, 50);
                }
            }
            WinKey::Spotlight => self.toggle_spotlight(),
            WinKey::Run => {
                if !crate::ui::spotlight::is_open() {
                    self.open_spotlight();
                }
                crate::ui::spotlight::set_query(">");
            }
            WinKey::Mission => self.toggle_mission(),
            WinKey::Desktop => self.show_desktop(),
            WinKey::Files => {
                let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
                let folder = crate::shell::user_folder();
                shell::open_async(&format!("{windir}\\explorer.exe"), Some(&format!("\"{folder}\"")));
            }
            // No menu bar (companion mode, menubar off): Windows' own panels, by their links
            // (the freed key itself no longer opens them).
            WinKey::Control if self.bar.is_none() && !crate::shell::is_shell() => {
                shell::open_async("ms-actioncenter:controlcenter/&showFooter=true", None);
            }
            WinKey::Notifications if self.bar.is_none() && !crate::shell::is_shell() => {
                shell::open_async("ms-actioncenter:", None);
            }
            WinKey::Control => self.toggle_control_center(),
            WinKey::Notifications => self.open_notification_center(),
            WinKey::Settings => self.open_settings(crate::ui::settings::Pane::General),
            WinKey::Dock => self.dock_keyboard(true),
            // Windows' own screen snip (the Snipping Tool's overlay), as Explorer would.
            WinKey::Snip => shell::open_async("ms-screenclip:", None),
        }
        true
    }

    /// Explorer restarted (TaskbarCreated): it read `DisabledHotkeys` again as it started, so
    /// the freed letters may have changed; tried again shortly (companion mode only).
    pub(super) fn takeover_explorer_restarted(&self) {
        if !crate::shell::is_shell() && (takeover::written() || self.cfg.win_key_spotlight) {
            self.one_shot(TIMER_TAKEOVER_RETRY, 2000);
        }
    }

    /// Start: config.ini's `takeover` is the switch. When it and the registry disagree (the
    /// file was edited, or `--restore-shell` ran without the app), the registry follows; no
    /// alert at start, the log says when a sign-out is needed. Never with an unreadable
    /// config (its defaults would turn the switch off).
    fn takeover_startup(&mut self) {
        if self.cfg.is_unreadable() {
            return;
        }
        // Never a UAC prompt here: the Dock, the menu bar and the shell's ready signal would wait
        // on it. A part that needs one is logged and waits for a change in Settings.
        let on = self.cfg.takeover;
        let same = !on || takeover::parts_written() == self.takeover_parts();
        match takeover::at_start(on, takeover::written(), takeover::left_over(), same) {
            takeover::AtStart::Switch => {
                match takeover::set_quiet(on, self.takeover_parts()) {
                    Ok(st) => log(&format!("take over: config.ini says {}; now {}", if on { "on" } else { "off" }, st.name())),
                    Err(e) => log(&format!("take over: {e}")),
                }
                self.shell_hotkeys(!self.game_mode);
                return;
            }
            // The parts follow config.ini too (edited, or the notification takeover changed).
            takeover::AtStart::Parts => {
                if let Err(e) = takeover::set_quiet(true, self.takeover_parts()) {
                    log(&format!("take over: {e}"));
                }
            }
            // A part an earlier turn-off could not put back: tried again at every start.
            takeover::AtStart::Leftover => match takeover::set_quiet(false, takeover::Parts::default()) {
                Ok(_) => log("take over: the part left from an earlier turn-off is restored (sign out to finish)"),
                Err(e) => log(&format!("take over: {e}")),
            },
            takeover::AtStart::Nothing => {}
        }
        if on {
            log(&format!("take over: {}", takeover::state().name()));
        }
    }

    /// The takeover's parts config.ini asks for; the Notification Center part is refused (and
    /// the reason logged) while the notification takeover is on.
    fn takeover_parts(&self) -> takeover::Parts {
        takeover::parts_from(&self.cfg)
    }

    /// The switch is on and the parts written differ from the ones wanted (a part's setting or
    /// the notification takeover changed): the parts follow, on the worker. true = a change was
    /// sent (a sign-out finishes it).
    pub(super) fn takeover_parts_changed(&mut self) -> bool {
        self.takeover_parts_follow(None)
    }

    /// `ask`: the part whose sign-out alert may follow.
    fn takeover_parts_follow(&mut self, ask: Option<takeover::Part>) -> bool {
        if !self.cfg.takeover || !takeover::written() {
            return false;
        }
        let want = self.takeover_parts();
        // While a change is still on its way, what is written now says nothing: send it anyway.
        if takeover::parts_written() == want && TAKEOVER_JOBS.with(|j| j.get()) == 0 {
            return false;
        }
        let flags = match ask {
            Some(takeover::Part::QuickSettings) => DONE_ASK_QS,
            Some(takeover::Part::NotificationCenter) => DONE_ASK_NC,
            None => 0,
        };
        self.takeover_job(true, want, flags);
        true
    }

    /// `takeover::set(on, parts)` on the worker; `flags` (`DONE_*`) come back with the result.
    fn takeover_job(&mut self, on: bool, parts: takeover::Parts, flags: isize) {
        TAKEOVER_JOBS.with(|j| j.set(j.get() + 1));
        let ctrl = crate::app::ctrl_hwnd().0 as isize;
        let end = Ended {
            flags,
            tell: move |r| unsafe {
                let _ = PostMessageW(Some(HWND(ctrl as *mut _)), crate::shell::WM_APP_SHELL, WPARAM(crate::shell::OP_TAKEOVER_DONE), LPARAM(r));
            },
        };
        TAKEOVER_LANE.run(move || {
            let mut end = end;
            match takeover::set(on, parts) {
                Ok(_) => end.flags |= DONE_OK,
                Err(e) => log(&format!("take over: {e}")),
            }
        });
    }

    /// A takeover change is still on its way (config.ini follows when it ends).
    pub(super) fn takeover_running() -> bool {
        TAKEOVER_JOBS.with(|j| j.get()) > 0
    }

    /// A takeover change finished on the worker (`OP_TAKEOVER_DONE`).
    fn takeover_done(&mut self, r: isize) {
        let left = TAKEOVER_JOBS.with(|j| j.get());
        if left == 0 {
            // Not one of ours (any process can post this message).
            return;
        }
        TAKEOVER_JOBS.with(|j| j.set(left - 1));
        let ok = r & DONE_OK != 0;
        let on = r & DONE_ON != 0;
        // Off that only has a part left to restore is off too (`takeover::written`).
        let done = ok || (!on && !takeover::written());
        if done && r & DONE_SWITCH != 0 && self.cfg.takeover != on {
            self.cfg.takeover = on;
            self.save_cfg();
            self.flush_cfg();
        }
        self.shell_hotkeys(!self.game_mode);
        if ok && r & DONE_SWITCH != 0 {
            let st = takeover::state();
            log(&format!("take over: switched {}; {}", if on { "on" } else { "off" }, st.name()));
            if st == takeover::State::Pending && !crate::shell::is_shell() {
                crate::ui::dialog::request(crate::ui::dialog::DLG_TAKEOVER_SIGN_OUT);
            }
        } else if ok && !crate::shell::is_shell() {
            let part = if r & DONE_ASK_QS != 0 {
                Some(takeover::Part::QuickSettings)
            } else if r & DONE_ASK_NC != 0 {
                Some(takeover::Part::NotificationCenter)
            } else {
                None
            };
            if part.is_some_and(|p| takeover::part_state(p) == takeover::State::Pending) {
                crate::ui::dialog::request(crate::ui::dialog::DLG_TAKEOVER_SIGN_OUT);
            }
        }
        self.refresh_settings(false);
    }

    /// A part's choice and whether it is in effect (false while refused: the Notification
    /// Center part with the notification takeover on). For a Settings row.
    #[allow(dead_code)]
    pub fn takeover_part(&self, part: takeover::Part) -> (bool, bool) {
        let chosen = match part {
            takeover::Part::QuickSettings => self.cfg.takeover_quick_settings,
            takeover::Part::NotificationCenter => self.cfg.takeover_notification_center,
        };
        let (p, _) = takeover::select_parts(self.cfg.takeover_quick_settings, self.cfg.takeover_notification_center, self.cfg.notify_takeover);
        (chosen, p.has(part))
    }

    /// Choose a part (a Settings row): config.ini saved, the policy written or restored while
    /// the switch is on, then the "Sign out to finish" alert.
    #[allow(dead_code)]
    pub fn set_takeover_part(&mut self, part: takeover::Part, on: bool) {
        let slot = match part {
            takeover::Part::QuickSettings => &mut self.cfg.takeover_quick_settings,
            takeover::Part::NotificationCenter => &mut self.cfg.takeover_notification_center,
        };
        if *slot == on {
            return;
        }
        *slot = on;
        self.save_cfg();
        self.flush_cfg();
        self.takeover_parts_follow(Some(part));
    }

    /// "Take over Windows" on or off (`aroot --takeover`, and the Settings switch): values
    /// written or restored on the worker (a part may ask for administrator permission), then in
    /// `takeover_done` config.ini saved, the freed letters (re)registered and the "Sign out to
    /// finish" alert when Explorer still runs with the other values. Signing out only ever
    /// follows a click in that alert.
    pub(super) fn set_takeover(&mut self, on: bool) {
        let parts = self.takeover_parts();
        self.takeover_job(on, parts, DONE_SWITCH | if on { DONE_ON } else { 0 });
    }

    fn toggle_control_center(&mut self) {
        if self.bar.is_none() {
            return;
        }
        if self.panel.open && self.panel_seg == Some(Seg::Control) {
            self.close_panel(true);
        } else {
            self.with_bar(self.key_bar().unwrap_or(0), |a| a.open_panel(Seg::Control));
        }
    }

    /// WM_APP_MINIMIZE: a window that Show Desktop put away really went (see `Cleared`).
    pub(super) fn desktop_window_minimized(&self, started: bool, h: isize) {
        if started {
            DESKTOP_SHOWN.with(|d| d.borrow_mut().iter_mut().filter(|c| c.h == h).for_each(|c| c.went = true));
        }
    }

    /// Win+D (macOS Show Desktop): every app window minimized; again = they come back (the ones
    /// still minimized), the front one last so it is in front again. With a window opened or
    /// brought back in between the desktop is not shown any more: then Win+D shows it again.
    fn show_desktop(&mut self) {
        let cfg = &self.cfg;
        let procs = &mut self.procs;
        procs.begin_pass();
        let mut wins = Vec::new();
        for it in &self.dock.items {
            for &h in &it.windows {
                let shown = unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() };
                // Games are left alone: listed ones (by name: no process is opened) and ones
                // recognised by their window.
                let pid = sysinfo::window_pid(h);
                let game = cfg.is_unreadable() || sysinfo::is_game_pid(pid) || procs.name(pid).is_some_and(|n| cfg.protect(&n.to_lowercase()));
                if shown && !game {
                    wins.push(h);
                }
            }
        }
        let up: Vec<isize> = crate::ui::dock::z_sorted(&wins).into_iter().map(|h| h.0 as isize).collect();
        let away = |h: isize| unsafe { IsIconic(HWND(h as *mut _)).as_bool() };
        let (step, keep) = desktop_step(&up, &DESKTOP_SHOWN.with(|d| std::mem::take(&mut *d.borrow_mut())), away);
        // (Before the windows are asked: their answers are noted in it.)
        DESKTOP_SHOWN.with(|d| *d.borrow_mut() = keep);
        match step {
            DesktopStep::Restore(v) => v.into_iter().for_each(|h| shell::restore_window(HWND(h as *mut _))),
            DesktopStep::Minimize(v) => v.into_iter().for_each(|h| shell::minimize_window(HWND(h as *mut _))),
        }
    }

    /// Our own messages (`WM_APP_SHELL`).
    pub(super) fn shell_message(&mut self, op: usize, data: isize) {
        match op {
            // lParam = 1 + the pane's index (a `ms-settings:` link Aroot has a pane for).
            crate::shell::OP_SETTINGS => {
                let pane = usize::try_from(data - 1).ok().and_then(crate::ui::settings::catalog::Pane::from_index).unwrap_or(crate::ui::settings::Pane::General);
                self.open_settings(pane);
            }
            crate::shell::OP_TASKLIST if !self.game_mode => self.win_spotlight(),
            crate::shell::OP_TO_EXPLORER => self.restart_with_explorer(),
            crate::shell::OP_TAKEOVER_ON => self.set_takeover(true),
            crate::shell::OP_TAKEOVER_OFF => self.set_takeover(false),
            crate::shell::OP_TAKEOVER_DONE => self.takeover_done(data),
            _ => {}
        }
    }

    /// Apple menu, shell mode.
    pub(super) fn shell_command(&mut self, cmd: u32) {
        match cmd {
            CMD_RESTART_EXPLORER => {
                if !crate::ui::dialog::request(crate::ui::dialog::DLG_TO_EXPLORER) {
                    self.restart_with_explorer();
                }
            }
            CMD_SHELL_QUIT => {
                // The session keeps a shell: Explorer once Aroot's windows are gone.
                crate::shell::explorer_on_exit();
                self.command(CMD_QUIT, 0, &MenuCtx::DockBg);
            }
            _ => {}
        }
    }

    /// Back to Explorer: shell mode off (Winlogon value removed), Aroot quits, Explorer starts
    /// as the shell, and a new Aroot takes over beside it (companion mode).
    fn restart_with_explorer(&mut self) {
        if !crate::shell::is_shell() {
            return;
        }
        crate::shell::disable_shell_setting();
        crate::shell::clear_crash_counter();
        self.flush_cfg();
        match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).args(["--restarted", "--noshell"]).spawn()) {
            Ok(_) => log("shell mode: restarting with Explorer"),
            Err(e) => log(&format!("shell mode: no new Aroot beside Explorer ({e}); Explorer only")),
        }
        crate::shell::explorer_on_exit();
        self.command(CMD_QUIT, 0, &MenuCtx::DockBg);
    }

    /// Use Aroot as the Windows shell: write or remove the Winlogon value, then offer to sign
    /// out when the next sign-in will differ from now. No longer in System Settings (ADR-023:
    /// shell mode stays a developer flag, `--shell`); kept for that.
    #[allow(dead_code)]
    pub(super) fn toggle_shell_setting(&mut self) {
        let ok = if crate::shell::shell_setting_on() { crate::shell::disable_shell_setting() } else { crate::shell::enable_shell_setting() };
        self.refresh_settings(false);
        if ok && crate::shell::shell_setting_on() != crate::shell::is_shell() {
            crate::ui::dialog::request(crate::ui::dialog::DLG_SHELL_SIGN_OUT);
        }
    }

    /// The Apple menu's last items: in shell mode Quit leaves Explorer behind, and there is a
    /// way back to Explorer.
    pub(super) fn shell_logo_items(&self) -> Vec<MenuItem> {
        if crate::shell::is_shell() {
            vec![MenuItem::new("Restart with Explorer…", CMD_RESTART_EXPLORER), MenuItem::new("Quit Aroot", CMD_SHELL_QUIT)]
        } else {
            vec![MenuItem::new("Quit Aroot", CMD_QUIT)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_d_shows_the_desktop_unless_it_is_shown() {
        let c = |h, went| Cleared { h, went };
        let none = |_| false;
        // Everything goes, the front one first.
        let (step, saved) = desktop_step(&[1, 2, 3], &[], none);
        assert_eq!(step, DesktopStep::Minimize(vec![1, 2, 3]));
        assert_eq!(saved, [c(1, false), c(2, false), c(3, false)]);
        let went = [c(1, true), c(2, true), c(3, true)];
        // Again: back, the front one last.
        assert_eq!(desktop_step(&[], &went, |_| true), (DesktopStep::Restore(vec![3, 2, 1]), vec![]));
        // One was closed meanwhile.
        assert_eq!(desktop_step(&[], &went, |h| h != 2).0, DesktopStep::Restore(vec![3, 1]));
        // One was brought back, or a new one opened: the desktop again, and then only that one back.
        assert_eq!(desktop_step(&[1], &went, |h| h != 1), (DesktopStep::Minimize(vec![1]), vec![c(1, false)]));
        assert_eq!(desktop_step(&[9], &went, |_| true), (DesktopStep::Minimize(vec![9]), vec![c(9, false)]));
        // A window that never minimizes doesn't stop the others from coming back.
        let stuck = [c(1, false), c(2, true)];
        assert_eq!(desktop_step(&[1], &stuck, |h| h == 2), (DesktopStep::Restore(vec![2]), vec![]));
        // Nor is it taken for one the user brought back later.
        let (step, saved) = desktop_step(&[5, 1], &stuck, |h| h == 2);
        assert_eq!((step, saved), (DesktopStep::Minimize(vec![5]), vec![c(5, false), c(1, false)]));
        // Alone on screen it is asked again (it only hung last time).
        assert_eq!(desktop_step(&[1], &[c(1, false)], none), (DesktopStep::Minimize(vec![1]), vec![c(1, false)]));
        // Nothing open at all.
        assert_eq!(desktop_step(&[], &[], none), (DesktopStep::Minimize(vec![]), vec![]));
    }

    #[test]
    fn a_takeover_change_always_reports_once() {
        let told = std::rc::Rc::new(RefCell::new(Vec::new()));
        let end = |flags| {
            let t = told.clone();
            Ended { flags, tell: move |r| t.borrow_mut().push(r) }
        };
        // It ran and worked.
        let e = end(DONE_SWITCH);
        let job = move || {
            let mut e = e;
            e.flags |= DONE_OK;
        };
        job();
        assert_eq!(told.take(), [DONE_SWITCH | DONE_OK]);
        // It never ran: no thread could be started, the waiting jobs are dropped.
        let e = end(DONE_SWITCH | DONE_ON);
        let job: Box<dyn FnOnce()> = Box::new(move || {
            let mut e = e;
            e.flags |= DONE_OK;
        });
        drop(job);
        assert_eq!(told.take(), [DONE_SWITCH | DONE_ON]);
    }
}
