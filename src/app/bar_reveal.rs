//! The menu bar over an app in full screen (ADR-032, macOS): resting the pointer on the top edge
//! of that display brings its bar down over the app; it goes once the pointer left it and nothing
//! of it is open.
//!
//! The way in is an invisible strip on the top edge, like the Dock's on the bottom edge
//! (`dock_visit.rs`), there only while an app in full screen is on the display. The first mouse
//! move on it makes it click-through and starts one timer: the app gets every click at the top,
//! and nothing happens unless the pointer is still there when the timer is up. Nothing polls.
//!
//! Never over a game: a window that isn't surely an app gets no strip (`sure_app`), and the same
//! is asked again, with more, right before the bar comes (`may_reveal`).
//!
//! The bar comes down on a solid face of its own (`Bar::over`), drawn in software: no glass, no
//! capture, no reading of the app's pixels.

use super::*;
use crate::system::fullscreen;

/// Invisible strip on the top edge of a display with an app in full screen.
pub(super) const ROLE_BAR_EDGE: isize = 280;
/// The pointer is on a strip: is it still there?
pub(super) const TIMER_BAR_DWELL: usize = 280;
/// The pointer left the bar, or something of it closed: does it go?
pub(super) const TIMER_BAR_CONCEAL: usize = 281;

/// Rest on the top edge (ms): at least this, more when the Dock's `reveal_delay_ms` is longer.
/// Apps have tabs and buttons up there, the bottom edge is mostly free.
const DWELL_MS: u32 = 350;
/// A mouse button is down at the top edge (a drag, a press on a tab): looked at again after this,
/// at most `HELD_LOOKS` times.
const HELD_MS: u32 = 400;
const HELD_LOOKS: u8 = 5;
/// How long the bar stays after the pointer left it, right after it came, and after a click on a
/// tray icon (its app takes a moment to open its menu).
const LEAVE_MS: u32 = 350;
const FIRST_MS: u32 = 900;
const TRAY_MS: u32 = 1500;

/// The strip of one display.
struct Strip {
    hwnd: HWND,
    mon: RECT,
    s: f32,
    /// The app in full screen there.
    app: isize,
    /// The pointer came to it: click-through until the timer is up.
    waiting: bool,
    looks: u8,
}

/// The bar that is down over an app.
struct Over {
    mon: RECT,
    app: isize,
    /// On its way out.
    leaving: bool,
    /// A tray icon was clicked: its app's menu may be in front.
    tray: bool,
}

#[derive(Default)]
pub(super) struct BarReveal {
    strips: Vec<Strip>,
    over: Option<Over>,
}

impl BarReveal {
    pub(super) fn owns(&self, h: HWND) -> bool {
        self.strips.iter().any(|s| s.hwnd == h)
    }
}

// ---------------------------------------------------------------- decisions (pure)

/// A window in full screen that is surely an app, by its class and program: browsers and
/// Electron apps, video players, Terminal, desktop WinUI apps. Narrower than the Dock's rule
/// (`decide::app_class`): a Store window, a Java window or an unknown Qt program may be a
/// game or an emulator, so no bar comes down over those.
fn sure_app(class: &str, exe: &str) -> bool {
    if exe.is_empty() {
        return false;
    }
    class.starts_with("Chrome_WidgetWin_")
        || matches!(class, "MozillaWindowClass" | "WinUIDesktopWin32WindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS" | "mpv" | "MediaPlayerClassicW" | "PotPlayer64" | "PotPlayer")
        || (class.starts_with("Qt") && class.ends_with("QWindowIcon") && matches!(exe, "vlc.exe" | "smplayer.exe" | "telegram.exe"))
}

/// Where the strip of display `mon` is: its whole top edge, 1 DIP tall.
fn strip_rect(mon: &RECT, s: f32) -> RECT {
    RECT { bottom: mon.top + s.round().max(1.0) as i32, ..*mon }
}

fn inside(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

#[derive(Debug, PartialEq)]
enum Next {
    Reveal,
    /// A button is down: look again.
    Look,
    /// Nothing here: the strip waits for the next visit.
    Rearm,
}

/// The dwell is over: what now?
fn rested(at_edge: bool, held: bool, looks: u8) -> Next {
    match (at_edge, held) {
        (true, false) => Next::Reveal,
        (true, true) if looks < HELD_LOOKS => Next::Look,
        _ => Next::Rearm,
    }
}

/// The pointer may go where it wants (`clip` = the rect it is confined to): a program that holds
/// it plays (mouse look in a web game, a remote desktop).
fn pointer_free(clip: &RECT, desktop: &RECT) -> bool {
    clip.left <= desktop.left && clip.top <= desktop.top && clip.right >= desktop.right && clip.bottom >= desktop.bottom
}

/// Does the bar stay: the pointer is on it, or something of it is open.
fn stays(on_bar: bool, open: bool, tray_menu: bool) -> bool {
    on_bar || open || tray_menu
}

// ---------------------------------------------------------------- reads

fn desktop_rect() -> RECT {
    unsafe {
        let (l, t) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        RECT { left: l, top: t, right: l + GetSystemMetrics(SM_CXVIRTUALSCREEN), bottom: t + GetSystemMetrics(SM_CYVIRTUALSCREEN) }
    }
}

pub(super) fn button_held() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0)
}

/// The window under the pointer is none of ours: it covers the bar there.
fn covered() -> bool {
    let mut p = POINT::default();
    if unsafe { GetCursorPos(&mut p) }.is_err() {
        return true;
    }
    sysinfo::window_pid(unsafe { WindowFromPoint(p) }) != std::process::id()
}

/// Where the pointer is along the bar (its own x); None = not on it.
pub(super) fn at_bar(b: &Bar) -> Option<f32> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    inside(&RECT { left: b.x, top: b.y, right: b.x + b.w, bottom: b.y + b.h }, p).then_some((p.x - b.x) as f32)
}

fn click_through(h: HWND, on: bool) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let want = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
        if want != ex {
            SetWindowLongPtrW(h, GWL_EXSTYLE, want as isize);
        }
    }
}

/// Show `h` above everything (some players make their window in full screen topmost too).
fn show_on_top(h: HWND) {
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

impl App {
    // ------------------------------------------------------------ the strips

    /// The strips the displays need now. After every look at full screen and game mode, and after
    /// a layout: one per display whose bar is away for an app, none while a game runs anywhere.
    pub(super) fn sync_strips(&mut self) {
        if self.bar_at.is_some() {
            return;
        }
        let mut want: Vec<(RECT, f32, isize)> = Vec::new();
        if self.bar.is_some() && !self.game_mode && !self.ui_hidden && !self.cleaned_up && !self.staged() {
            want.extend(self.full_app.map(|h| (self.mon, self.scale, h)));
            want.extend(self.bars.iter().filter_map(|e| e.full.map(|h| (e.mon, e.scale, h))));
        }
        if want.is_empty() && self.reveal.strips.is_empty() {
            return;
        }
        let mut old = std::mem::take(&mut self.reveal.strips);
        let mut strips = Vec::new();
        for (mon, s, app) in want {
            // (A window's class and program don't change: asked once.)
            if let Some(i) = old.iter().position(|o| (o.mon, o.s, o.app) == (mon, s, app)) {
                strips.push(old.swap_remove(i));
                continue;
            }
            if !self.surely_app(HWND(app as *mut _)) {
                continue;
            }
            let Ok(hwnd) = (unsafe { create(WS_EX_LAYERED, None, ROLE_BAR_EDGE, false) }) else { continue };
            let r = strip_rect(&mon, s);
            unsafe {
                // Alpha 1/255: receives the mouse, shows nothing.
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            strips.push(Strip { hwnd, mon, s, app, waiting: false, looks: 0 });
        }
        for o in old {
            unsafe {
                let _ = DestroyWindow(o.hwnd);
            }
        }
        self.reveal.strips = strips;
        if self.reveal.strips.is_empty() {
            self.kill(TIMER_BAR_DWELL);
        }
        if self.reveal.over.as_ref().is_some_and(|o| !self.reveal.strips.iter().any(|s| (s.mon, s.app) == (o.mon, o.app))) {
            self.over_end();
        }
    }

    /// By class and program name (from the process snapshot: no handle), never a listed game.
    fn surely_app(&mut self, h: HWND) -> bool {
        if sysinfo::is_game_window(h) {
            return false;
        }
        self.procs.begin_pass();
        let exe = self.procs.name(sysinfo::window_pid(h)).unwrap_or_default().to_lowercase();
        sure_app(&sysinfo::class_name(h), &exe) && !self.cfg.is_game(&exe)
    }

    /// The pointer came to a strip.
    pub(super) fn strip_touched(&mut self, hwnd: HWND) {
        let Some(st) = self.reveal.strips.iter_mut().find(|s| s.hwnd == hwnd && !s.waiting) else { return };
        st.waiting = true;
        st.looks = 0;
        // From here on the clicks are the app's again.
        click_through(hwnd, true);
        self.one_shot(TIMER_BAR_DWELL, self.cfg.reveal_delay_ms.max(DWELL_MS));
    }

    pub(super) fn on_dwell_timer(&mut self) {
        self.kill(TIMER_BAR_DWELL);
        let mut p = POINT::default();
        let here = unsafe { GetCursorPos(&mut p) }.is_ok();
        for i in 0..self.reveal.strips.len() {
            let st = &self.reveal.strips[i];
            if !st.waiting {
                continue;
            }
            match rested(here && inside(&strip_rect(&st.mon, st.s), p), button_held(), st.looks) {
                Next::Reveal if self.may_reveal(i, p) => self.reveal_bar(i),
                Next::Look => {
                    self.reveal.strips[i].looks += 1;
                    self.one_shot(TIMER_BAR_DWELL, HELD_MS);
                }
                _ => self.rearm_strip(i),
            }
        }
    }

    fn rearm_strip(&mut self, i: usize) {
        let st = &mut self.reveal.strips[i];
        st.waiting = false;
        click_through(st.hwnd, false);
    }

    /// Is everything still as it was when the strip was made, and nothing in the way? In doubt no
    /// bar comes.
    fn may_reveal(&mut self, i: usize, p: POINT) -> bool {
        let (mon, app) = (self.reveal.strips[i].mon, HWND(self.reveal.strips[i].app as *mut _));
        if self.game_mode || self.ui_hidden || self.staged() || self.vd.on || self.genie.active() || crate::ui::mission::is_open() {
            return false;
        }
        if !fullscreen::still_fills(app, &mon) || !super::game_mode::on_monitor(app, &mon) || !self.surely_app(app) {
            return false;
        }
        // The app itself is what the pointer is on (no overlay of something else).
        let under = unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) };
        if under != app && sysinfo::window_pid(under) != sysinfo::window_pid(app) {
            return false;
        }
        let mut clip = RECT::default();
        if unsafe { GetClipCursor(&mut clip) }.is_ok() && !pointer_free(&clip, &desktop_rect()) {
            return false;
        }
        // Exclusive full screen or a presentation somewhere.
        !unsafe { SHQueryUserNotificationState() }.is_ok_and(|q| q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE)
    }

    // ------------------------------------------------------------ the bar over the app

    /// The bar of display `mon`, if it has one.
    fn bar_for(&self, mon: &RECT) -> Option<usize> {
        if self.home_space().0 == *mon {
            return Some(0);
        }
        self.bars.iter().position(|e| e.mon == *mon).map(|i| i + 1)
    }

    /// The bar of display `mon` is down over an app.
    pub(super) fn is_over(&self, mon: &RECT) -> bool {
        self.reveal.over.as_ref().is_some_and(|o| o.mon == *mon)
    }

    /// The main bar is on screen: no app in full screen there, or down over it.
    pub(super) fn main_bar_up(&self) -> bool {
        self.full_app.is_none() || self.is_over(&self.home_space().0)
    }

    fn reveal_bar(&mut self, i: usize) {
        let (hwnd, mon, app) = (self.reveal.strips[i].hwnd, self.reveal.strips[i].mon, self.reveal.strips[i].app);
        // (One bar at a time: that of the display touched last.)
        self.over_end();
        let Some(k) = self.bar_for(&mon) else { return self.rearm_strip(i) };
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        self.reveal.over = Some(Over { mon, app, leaving: false, tray: false });
        // Drawn before it shows: its last picture is from before the app went into full screen.
        self.with_bar(k, |a| {
            if let Some(b) = &mut a.bar {
                b.set_over(true);
            }
            a.render_bar();
        });
        if k == 0 {
            if let Some(b) = &self.bar {
                show_on_top(b.fg);
                b.publish_rect(true);
            }
            self.status_link();
        } else {
            self.bars_visible();
            show_on_top(self.bars[k - 1].bar.fg);
        }
        self.start_anim();
        self.one_shot(TIMER_BAR_CONCEAL, FIRST_MS);
    }

    /// The pointer is on this bar (inside `with_bar`): one on its way out turns back.
    pub(super) fn over_touched(&mut self) {
        let mon = self.mon;
        let Some(o) = self.reveal.over.as_mut().filter(|o| o.leaving && o.mon == mon) else { return };
        o.leaving = false;
        if let Some(b) = &mut self.bar {
            b.set_over(true);
        }
        self.start_anim();
    }

    /// The pointer left the bar, or a menu or panel of it closed: soon the bar may go.
    pub(super) fn over_left(&mut self) {
        if let Some(o) = &self.reveal.over {
            self.one_shot(TIMER_BAR_CONCEAL, if o.tray { TRAY_MS } else { LEAVE_MS });
        }
    }

    /// A tray icon of this bar (inside `with_bar`) was clicked.
    pub(super) fn over_tray_clicked(&mut self) {
        let mon = self.mon;
        if let Some(o) = self.reveal.over.as_mut().filter(|o| o.mon == mon) {
            o.tray = true;
        }
    }

    /// Another window came to the front (after full screen was looked at again).
    pub(super) fn over_foreground(&mut self, fg: HWND) {
        let Some(o) = &mut self.reveal.over else { return };
        if o.app == fg.0 as isize {
            o.tray = false;
        }
        self.one_shot(TIMER_BAR_CONCEAL, LEAVE_MS);
    }

    /// The window in front is the menu (or its hidden owner) of a tray icon clicked on the bar
    /// over display `mon`: the app stays in full screen under it. A real window ends full screen
    /// as it always does.
    pub(super) fn over_holds(&self, mon: &RECT, fg: HWND) -> Option<isize> {
        let o = self.reveal.over.as_ref().filter(|o| o.tray && o.mon == *mon)?;
        let app = HWND(o.app as *mut _);
        (fg != app && !self.is_own(fg) && !sysinfo::is_app_window(fg) && fullscreen::still_fills(app, mon)).then_some(o.app)
    }

    pub(super) fn on_bar_conceal(&mut self) {
        self.kill(TIMER_BAR_CONCEAL);
        let Some(mon) = self.reveal.over.as_ref().filter(|o| !o.leaving).map(|o| o.mon) else { return };
        let Some(k) = self.bar_for(&mon) else { return self.over_end() };
        let dragging = self.bar_drag.is_some();
        let fg = unsafe { GetForegroundWindow() };
        let tray_menu = !fg.is_invalid() && self.over_holds(&mon, fg).is_some();
        let stay = self.with_bar(k, |a| {
            let Some(b) = &mut a.bar else { return false };
            let on_bar = at_bar(b).is_some() && !covered();
            if !stays(on_bar, b.active.is_some() || dragging, tray_menu) {
                return false;
            }
            // The bar came under a pointer that rests: leaving it must be noticed.
            if on_bar && !b.tracking {
                b.tracking = true;
                Self::track_leave(b.fg);
                a.one_shot(TIMER_BAR_CONCEAL, FIRST_MS);
            }
            true
        });
        if !stay {
            self.over_leave(k);
        }
    }

    fn over_leave(&mut self, k: usize) {
        self.hide_tip();
        if let Some(o) = &mut self.reveal.over {
            o.leaving = true;
        }
        self.with_bar(k, |a| {
            if let Some(b) = &mut a.bar {
                b.set_over(false);
            }
        });
        // (Reduce Motion: it is gone already.)
        if !self.over_arrived() {
            self.start_anim();
        }
    }

    /// The bar that was leaving is out of sight: its windows go, the strip waits again. Looked at
    /// after every animation step. true = done.
    pub(super) fn over_arrived(&mut self) -> bool {
        let Some(mon) = self.reveal.over.as_ref().filter(|o| o.leaving).map(|o| o.mon) else { return false };
        let gone = match self.bar_for(&mon) {
            Some(k) => self.with_bar(k, |a| a.bar.as_ref().is_none_or(|b| b.over_gone())),
            None => true,
        };
        if gone {
            self.over_end();
        }
        gone
    }

    /// Full screen on display `mon` ends or goes to another window (`full`): the bar over it goes
    /// at once, the usual one may follow.
    pub(super) fn over_changed(&mut self, mon: &RECT, full: Option<isize>) {
        if self.reveal.over.as_ref().is_some_and(|o| o.mon == *mon && Some(o.app) != full) {
            self.over_end();
        }
    }

    /// No bar over an app any more, at once.
    pub(super) fn over_end(&mut self) {
        let Some(o) = self.reveal.over.take() else { return };
        self.kill(TIMER_BAR_CONCEAL);
        self.hide_tip();
        self.cancel_bar_drag();
        if let Some(k) = self.bar_for(&o.mon) {
            self.with_bar(k, |a| {
                if let Some(b) = &mut a.bar {
                    b.end_over();
                    b.set_tray_open(false, true);
                }
            });
            if k == 0 {
                if let Some(b) = &self.bar {
                    unsafe {
                        let _ = ShowWindow(b.fg, SW_HIDE);
                    }
                    b.publish_rect(false);
                }
            } else {
                self.bars[k - 1].hide();
            }
            self.status_link();
        }
        if let Some(i) = self.reveal.strips.iter().position(|s| s.mon == o.mon) {
            self.rearm_strip(i);
            show_on_top(self.reveal.strips[i].hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_that_are_surely_apps() {
        for (c, e) in [("Chrome_WidgetWin_1", "chrome.exe"), ("MozillaWindowClass", "firefox.exe"), ("Qt5QWindowIcon", "vlc.exe"), ("mpv", "mpv.exe"), ("PotPlayer64", "potplayermini64.exe")] {
            assert!(sure_app(c, e), "{c}");
        }
        // Engines, what may be a game, and a program nobody knows the name of.
        for (c, e) in [
            ("UnrealWindow", "x.exe"),
            ("UnityWndClass", "x.exe"),
            ("SDL_app", "x.exe"),
            ("ApplicationFrameWindow", "applicationframehost.exe"),
            ("SunAwtFrame", "java.exe"),
            ("Qt6QWindowIcon", "emulator.exe"),
            ("Chrome_WidgetWin_1", ""),
        ] {
            assert!(!sure_app(c, e), "{c}");
        }
    }

    #[test]
    fn only_a_pointer_that_rests_brings_the_bar() {
        assert_eq!(rested(true, false, 0), Next::Reveal);
        assert_eq!(rested(false, false, 0), Next::Rearm, "it only passed by");
        assert_eq!(rested(true, true, 0), Next::Look, "a tab is being dragged");
        assert_eq!(rested(true, true, HELD_LOOKS), Next::Rearm, "no endless looking");
        assert_eq!(rested(false, true, 0), Next::Rearm);
    }

    #[test]
    fn the_strip_is_the_top_edge_of_its_own_display() {
        let mon = RECT { left: 1920, top: -297, right: 4480, bottom: 1303 };
        assert_eq!(strip_rect(&mon, 2.0), RECT { left: 1920, top: -297, right: 4480, bottom: -295 });
        assert_eq!(strip_rect(&mon, 1.0).bottom, -296);
        assert!(inside(&strip_rect(&mon, 1.0), POINT { x: 2000, y: -297 }));
        assert!(!inside(&strip_rect(&mon, 1.0), POINT { x: 1919, y: -297 }), "the display beside it");
    }

    #[test]
    fn a_held_pointer_belongs_to_the_program_that_holds_it() {
        let all = RECT { left: -1920, top: 0, right: 2560, bottom: 1440 };
        assert!(pointer_free(&all, &all));
        assert!(!pointer_free(&RECT { left: 0, top: 0, right: 2560, bottom: 1440 }, &all));
    }

    #[test]
    fn the_bar_stays_while_it_is_used() {
        assert!(!stays(false, false, false));
        assert!(stays(true, false, false) && stays(false, true, false) && stays(false, false, true));
    }
}
