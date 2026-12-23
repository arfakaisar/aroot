//! The Windows session (ADR-037): locked, unlocked, handed to another user, or seen over Remote
//! Desktop. Windows says so (`WTSRegisterSessionNotification`); nothing polls.
//!
//! While nobody is at it ("away") nothing is judged and nothing moves: the lock screen fills a
//! display like a game, displays come and go while they sleep, and all of it is over a moment
//! later. Liquid Glass captures end, no animation starts, the game stats rest, what hangs open
//! closes. Coming back is one step: is the layout still right, the glass once, one look at what is
//! in front.
//!
//! The notice of the unlock may come before the desktop is drawn, or (it never did, but an app
//! frozen for good would be the worst outcome) not at all. So the first window in front after the
//! lock screen brings everything back as well, and Windows is asked when one is in front while the
//! last word was "locked".

use super::decide;
use super::*;
use windows::Win32::System::RemoteDesktop::*;

/// The session changed: wParam = the `WTS_*` code.
pub(super) const WM_APP_SESSION: u32 = WM_APP + 400;
/// Unlocked, and no window came to the front: come back anyway.
pub(super) const TIMER_SESSION: usize = 300;
const COME_BACK_MS: u32 = 1500;

const CLASS: PCWSTR = w!("arootSession");

/// Nobody is at the session, or they are only just back. Read by what draws.
static AWAY: AtomicBool = AtomicBool::new(false);
/// Seen over Remote Desktop.
static REMOTE: AtomicBool = AtomicBool::new(false);

/// Nothing of ours is seen: no new animation, no captures.
pub(super) fn away() -> bool {
    AWAY.load(Ordering::Relaxed)
}

/// Over Remote Desktop: DWM's glass (every frame of ours would cross the network, and the capture
/// device is a software one), and no motion (`ui::appearance`).
pub(super) fn remote() -> bool {
    REMOTE.load(Ordering::Relaxed)
}

fn remote_now() -> bool {
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

// ---------------------------------------------------------------- decisions (pure)

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Session {
    locked: bool,
    /// No screen shows it: another user's session is up, or the remote connection ended.
    gone: bool,
    /// Unlocked, but not back yet: the lock screen is still in front, or nothing is.
    due: bool,
}

/// What is in front, as far as the session goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Front {
    Lock,
    /// The sign-in screen (it has a desktop of its own), or a moment without a window.
    Nothing,
    Window,
}

impl Session {
    /// Nobody can see or use it.
    fn shut(self) -> bool {
        self.locked || self.gone
    }

    fn away(self) -> bool {
        self.shut() || self.due
    }

    /// A notice from Windows (`WTS_*`).
    fn notice(self, code: u32) -> Session {
        let mut n = self;
        match code {
            WTS_SESSION_LOCK => n.locked = true,
            WTS_SESSION_UNLOCK => n.locked = false,
            WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => n.gone = true,
            WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => n.gone = false,
            _ => return self,
        }
        n.due = !n.shut() && self.away();
        n
    }

    /// `front` is in front. `shut` asks Windows whether the session is locked or disconnected
    /// (None = no answer); asked only when a window contradicts the last word.
    fn front(self, front: Front, shut: impl FnOnce() -> Option<bool>) -> Session {
        match front {
            // Its notice may still be on the way (or there is none).
            Front::Lock if !self.away() => Session { locked: true, ..self },
            Front::Lock | Front::Nothing => self,
            Front::Window if self.shut() && shut() == Some(true) => self,
            Front::Window => Session::default(),
        }
    }

    /// The time for a window to show up is over.
    fn timeout(self, front: Front) -> Session {
        if self.due && front != Front::Lock {
            Session::default()
        } else {
            self
        }
    }
}

// ---------------------------------------------------------------- reads

/// Is the session locked or disconnected, says Windows? None = no answer.
fn ask_shut() -> Option<bool> {
    let mut buf = PWSTR::null();
    let mut len = 0u32;
    unsafe {
        WTSQuerySessionInformationW(None, WTS_CURRENT_SESSION, WTSSessionInfoEx, &mut buf, &mut len).ok()?;
        // SAFETY: on success `buf` holds `len` bytes, a WTSINFOEXW of level 1, until it is freed.
        let info = (len as usize >= std::mem::size_of::<WTSINFOEXW>()).then(|| std::ptr::read_unaligned(buf.0 as *const WTSINFOEXW));
        WTSFreeMemory(buf.0 as *mut _);
        let l = info.filter(|i| i.Level == 1)?.Data.WTSInfoExLevel1;
        match l.SessionFlags as u32 {
            WTS_SESSIONSTATE_LOCK => Some(true),
            WTS_SESSIONSTATE_UNLOCK => Some(l.SessionState != WTSActive),
            _ => None,
        }
    }
}

/// Our own window for the notices: they are posted on, so none is lost while the app is busy.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_WTSSESSION_CHANGE {
        let _ = PostMessageW(Some(ctrl_hwnd()), WM_APP_SESSION, wp, LPARAM(0));
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

thread_local! {
    static STATE: Cell<Session> = const { Cell::new(Session { locked: false, gone: false, due: false }) };
    /// The window registered for the notices.
    static WINDOW: Cell<isize> = const { Cell::new(0) };
    /// Since when the session is away (for the log).
    static SINCE: Cell<Option<Instant>> = const { Cell::new(None) };
}

impl App {
    /// Aroot starts: before anything is judged or captured.
    pub(super) fn session_start(&mut self) {
        REMOTE.store(remote_now(), Ordering::Relaxed);
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&wc);
            match CreateWindowExW(WS_EX_TOOLWINDOW, CLASS, w!(""), WS_POPUP, 0, 0, 0, 0, None, None, Some(hinst.into()), None) {
                Ok(h) => {
                    WINDOW.with(|w| w.set(h.0 as isize));
                    // Without it the lock screen in front still says it (`session_foreground`).
                    if let Err(e) = WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION) {
                        log(&format!("session notices: {e}"));
                    }
                }
                Err(e) => log(&format!("session notices: {e}")),
            }
        }
        // Started behind the lock screen (a restart that signed in by itself).
        if ask_shut() == Some(true) {
            self.session_set(Session { locked: true, ..Default::default() });
        }
    }

    pub(super) fn session_stop(&mut self) {
        self.kill(TIMER_SESSION);
        let h = HWND(WINDOW.with(|w| w.replace(0)) as *mut _);
        if !h.is_invalid() {
            unsafe {
                let _ = WTSUnRegisterSessionNotification(h);
                let _ = DestroyWindow(h);
            }
        }
    }

    /// `h` is the lock screen's window (its program by name, no handle).
    pub(super) fn is_lock_surface(&mut self, h: HWND) -> bool {
        !h.is_invalid() && decide::is_lock(&sysinfo::class_name(h), || self.procs.name(sysinfo::window_pid(h)))
    }

    fn session_front(&mut self) -> Front {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() {
            Front::Nothing
        } else if self.is_lock_surface(fg) {
            Front::Lock
        } else {
            Front::Window
        }
    }

    /// `WM_APP_SESSION`.
    pub(super) fn on_session(&mut self, code: u32) {
        if matches!(code, WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT) {
            self.session_remote();
        }
        let was = STATE.with(|s| s.get());
        self.session_set(was.notice(code));
        if STATE.with(|s| s.get()).due {
            // The desktop is up already: back at once. Else with the first window in front, which
            // comes with a foreground event.
            if self.session_front() == Front::Window {
                self.on_foreground();
            } else {
                self.one_shot(TIMER_SESSION, COME_BACK_MS);
            }
        }
    }

    pub(super) fn on_session_timer(&mut self) {
        self.kill(TIMER_SESSION);
        if !away() {
            return;
        }
        let front = self.session_front();
        self.session_set(STATE.with(|s| s.get()).timeout(front));
        if !self.session_frozen() {
            self.on_foreground();
        }
    }

    /// The front window changed: is the session (still) away? Then nothing else looks at it.
    pub(super) fn session_foreground(&mut self, fg: HWND) -> bool {
        if !away() && self.is_lock_surface(fg) {
            self.session_set(STATE.with(|s| s.get()).front(Front::Lock, || None));
        }
        let frozen = self.session_frozen();
        // A window in front, and Windows still says locked: its notice comes any moment. Asked
        // once more in case it doesn't.
        if frozen && self.session_front() == Front::Window {
            self.one_shot(TIMER_SESSION, COME_BACK_MS);
        }
        frozen
    }

    /// Nothing may be judged now. (Brings everything back when a window is in front again and
    /// Windows says that the session is open.)
    pub(super) fn session_frozen(&mut self) -> bool {
        if !away() {
            return false;
        }
        let front = self.session_front();
        if front == Front::Window {
            self.session_set(STATE.with(|s| s.get()).front(front, ask_shut));
        }
        away()
    }

    /// The clock's minute, away: a lost notice ends here at the latest.
    pub(super) fn session_minute(&mut self) {
        if away() && !self.session_frozen() {
            self.on_foreground();
        }
    }

    fn session_set(&mut self, now: Session) {
        let was = STATE.with(|s| s.replace(now));
        match (was.away(), now.away()) {
            (false, true) => self.session_leave(),
            (true, false) => self.session_back(),
            _ => {}
        }
    }

    /// Locked: what runs only to be seen rests.
    fn session_leave(&mut self) {
        SINCE.with(|s| s.set(Some(Instant::now())));
        // As in game mode: nothing hangs open behind the lock screen.
        self.close_menu(false);
        self.menu.hide_now();
        self.close_panel(false);
        self.panel.finish_close();
        self.close_preview();
        self.pour_end();
        self.hide_tip();
        self.cancel_bar_drag();
        self.dock_keyboard(false);
        crate::ui::spotlight::hide_now();
        self.mission_gone();
        crate::ui::switcher::hide_now();
        // A drag never ends behind the lock screen.
        MOVING.store(0, Ordering::Relaxed);
        // (What moves now comes to its end; nothing new starts.)
        AWAY.store(true, Ordering::Relaxed);
        crate::ui::liquid::pause(true);
        self.perf_sync();
        if crate::util::debug() {
            log("session: away, nothing is judged until it is back");
        }
    }

    /// Back: the displays as they are now, the glass once. The caller looks at the front window.
    fn session_back(&mut self) {
        AWAY.store(false, Ordering::Relaxed);
        self.kill(TIMER_SESSION);
        super::play_on::woke();
        // First of all: is a game in front now? Then no capture or GPU work starts below.
        self.evaluate_game_mode();
        crate::ui::liquid::pause(false);
        // Windows may have said it too late for the notice of the connection.
        self.session_remote();
        // Every display is lit, and counts as used from now on.
        self.screens_wake();
        let moved = home_monitor() != (self.mon, self.scale) || self.bars_outdated() || self.dock_outdated() || self.screens_outdated();
        if self.game_mode {
            // Leaving it lays out and brings the glass back.
            self.pend.display |= moved;
        } else if moved {
            // (Glass and captures start over in there.)
            self.kill(TIMER_RELAYOUT);
            self.on_display_change();
        } else if !self.staged() {
            self.rearm_glass();
        }
        if !self.game_mode && !self.staged() && std::mem::take(&mut self.pend.liquid) {
            // Aroot started behind the lock screen.
            self.start_liquid();
            if crate::ui::liquid::active() && self.recover_glass() {
                self.retarget_location_hook();
            }
        }
        self.perf_sync();
        self.start_anim();
        crate::system::health::check("unlocked");
        let secs = SINCE.with(|s| s.take()).map_or(0, |t| t.elapsed().as_secs());
        log(&format!("session: back after {secs} s{}", if moved { ", displays changed" } else { "" }));
    }

    /// The session moved to a remote screen or back: other glass, and motion or none.
    fn session_remote(&mut self) {
        let now = remote_now();
        if REMOTE.swap(now, Ordering::Relaxed) == now {
            return;
        }
        log(if now { "session: over Remote Desktop, DWM glass and no motion" } else { "session: at the PC again" });
        if self.game_mode {
            (self.pend.look, self.pend.liquid, self.pend.display) = (true, true, true);
            return;
        }
        let look = crate::ui::appearance::refresh();
        self.start_liquid();
        self.recover_glass();
        if look {
            self.apply_palette();
        }
        // (Its displays are others: WM_DISPLAYCHANGE lays out.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> Option<bool> {
        panic!("not asked")
    }

    /// Live, against this PC's session: the notices can be asked for, and Windows answers.
    /// (The window never shows.)
    #[test]
    #[ignore]
    fn windows_answers() {
        unsafe {
            let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 0, 0, None, None, None, None).unwrap();
            WTSRegisterSessionNotification(h, NOTIFY_FOR_THIS_SESSION).unwrap();
            WTSUnRegisterSessionNotification(h).unwrap();
            let _ = DestroyWindow(h);
        }
        assert!(ask_shut().is_some());
        assert!(!remote_now() || ask_shut() == Some(false));
    }

    #[test]
    fn a_lock_and_an_unlock() {
        let s = Session::default().notice(WTS_SESSION_LOCK);
        assert!(s.away());
        // The lock screen, then the sign-in screen: nobody is asked.
        let s = s.front(Front::Lock, never).front(Front::Nothing, never);
        assert!(s.away());
        // Unlocked, the desktop not drawn yet: still nothing is judged.
        let s = s.notice(WTS_SESSION_UNLOCK);
        assert!(s.due && s.away());
        assert!(s.front(Front::Lock, never).away() && s.front(Front::Nothing, never).away());
        // The first window in front: back, without asking.
        assert!(!s.front(Front::Window, never).away());
    }

    #[test]
    fn the_first_window_comes_before_the_notice() {
        let s = Session::default().notice(WTS_SESSION_LOCK);
        // Windows still says locked: wait for the notice. A window behind the lock screen that
        // takes the front is no unlock.
        let s = s.front(Front::Window, || Some(true));
        assert!(s.locked);
        assert!(s.notice(WTS_SESSION_UNLOCK).due);
        // It says open: back, and the late notice changes nothing.
        let s = s.front(Front::Window, || Some(false));
        assert!(!s.away() && !s.notice(WTS_SESSION_UNLOCK).away());
    }

    #[test]
    fn without_notices_the_lock_screen_says_it() {
        let s = Session::default().front(Front::Nothing, never);
        assert!(!s.away(), "a moment without a window is no lock");
        let s = s.front(Front::Lock, never);
        assert!(s.locked);
        assert!(s.notice(WTS_SESSION_LOCK).locked, "the notice after it");
        let s = s.front(Front::Nothing, never);
        assert!(!s.front(Front::Window, || None).away(), "in doubt it is open: a game must be seen");
    }

    #[test]
    fn nothing_in_front_after_an_unlock_ends_too() {
        let s = Session::default().notice(WTS_SESSION_LOCK).notice(WTS_SESSION_UNLOCK);
        assert!(s.timeout(Front::Lock).away(), "the lock screen is still there: a foreground event follows");
        assert!(!s.timeout(Front::Nothing).away());
        // The timer of an unlock that was followed by another lock.
        let s = s.notice(WTS_SESSION_LOCK);
        assert!(!s.due && s.timeout(Front::Nothing).away());
    }

    #[test]
    fn another_user_and_remote_desktop() {
        // Fast user switching locks and disconnects; back it connects, then unlocks.
        let s = Session::default().notice(WTS_CONSOLE_DISCONNECT).notice(WTS_SESSION_LOCK);
        let s = s.notice(WTS_CONSOLE_CONNECT);
        assert!(s.away() && !s.due, "still locked");
        assert!(s.notice(WTS_SESSION_UNLOCK).due);
        // A remote connection that drops without a lock.
        let s = Session::default().notice(WTS_REMOTE_DISCONNECT);
        assert!(s.gone);
        assert!(s.notice(WTS_CONSOLE_CONNECT).due);
        // Notices that say nothing about it, and an unlock out of nowhere.
        assert_eq!(Session::default().notice(WTS_SESSION_LOGON), Session::default());
        assert!(!Session::default().notice(WTS_SESSION_UNLOCK).away());
    }
}
