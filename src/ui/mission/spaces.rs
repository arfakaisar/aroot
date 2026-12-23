//! Mission Control and Windows' virtual desktops (ADR-035): the strip's state, the clicks and
//! keys that go to another desktop, and what happens around a switch.
//!
//! The decisions are `switch.rs`'s; this carries them out. Every press goes through the app first
//! (`WM_APP_SPACES`, `NEED_KEYS`), which looks for a running game right before it. The registry
//! watch, the one timer (a deadline, never repeated) and the worker for the tiles' pictures exist
//! only while Mission Control is open.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::System::SystemInformation::GetTickCount64;

use super::strip::{Hit, Strip};
use super::switch::{Act, Goal, Guard, Switch, Why};
use super::*;
use crate::system::spaces::{self, Id, Snapshot, Watch};

/// To the app's control window: wParam = `NEED_*`.
pub const WM_APP_SPACES: u32 = WM_APP + 310;
/// A shortcut is about to be pressed: look for a game, then call `press`.
pub const NEED_KEYS: usize = 0;
/// Another desktop is in use: hand in its windows (`arrived`).
pub const NEED_WINDOWS: usize = 1;
/// It closed on its way to another desktop.
pub const NEED_CLOSED: usize = 2;

/// To the overlay: the desktops changed in the registry; the tiles' pictures are ready.
const WM_CHANGED: u32 = WM_APP + 311;
const WM_ART: u32 = WM_APP + 312;
const TIMER: usize = 1;

/// What the worker found out: the windows of other desktops, and for each display every desktop's
/// wallpaper at tile size (None: that display has the picture already).
struct Art {
    placed: Vec<(Id, RECT)>,
    screens: Vec<ScreenArt>,
}

struct ScreenArt {
    mon: RECT,
    size: (i32, i32),
    pics: Vec<(Id, String, Option<Vec<u32>>)>,
}

static ART: Mutex<Option<Art>> = Mutex::new(None);
/// A worker is out (one at a time: it may hang on a busy Explorer or a dead network path).
static WORKING: AtomicBool = AtomicBool::new(false);

pub(super) struct Spaces {
    pub snap: Snapshot,
    watch: Option<Watch>,
    sw: Switch,
    /// Ctrl+← / → while Ctrl is held: the desktop to go to.
    pub aim: Option<usize>,
    /// A message, and the display it belongs on.
    pub note: Option<(usize, &'static str)>,
    /// The display used last: messages go there.
    at: usize,
    /// The overlay is transparent under Windows' slide.
    under: bool,
    /// Arrived, and the app is handing in that desktop's windows: the focus comes back with them.
    arriving: bool,
    /// The desktop whose windows are shown.
    pub shown: Option<Id>,
    pub elsewhere: Vec<isize>,
    /// The pictures are out of date, but the worker is still busy.
    again: bool,
}

impl Spaces {
    pub fn new() -> Spaces {
        Spaces {
            snap: Snapshot::default(),
            watch: None,
            sw: Switch::default(),
            aim: None,
            note: None,
            at: 0,
            under: false,
            arriving: false,
            shown: None,
            elsewhere: Vec::new(),
            again: false,
        }
    }

    /// Desktops can be switched here: Windows keeps a list, so a switch can be confirmed.
    pub fn can(&self) -> bool {
        self.watch.is_some()
    }

    /// A switch is under way that takes the focus with it.
    pub fn away(&self) -> bool {
        self.arriving || self.sw.busy() && self.sw.pressed()
    }

    /// A switch is under way.
    pub fn busy(&self) -> bool {
        self.arriving || self.sw.busy()
    }

    /// Nothing half chosen, no message.
    pub fn quiet(&mut self) {
        self.aim = None;
        self.note = None;
    }
}

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

fn say(w: Why) -> &'static str {
    match w {
        Why::Game => "Desktops can’t be switched while a game is running.",
        Why::Held => "Let go of Ctrl, Alt, Shift and the Windows key, then try again.",
        Why::Unknown => "Windows doesn’t say which desktop is in use.",
        Why::Changed => "The desktops have changed. Try again.",
        Why::Focus | Why::Blocked | Why::NoAnswer => "Windows didn’t change the desktop.",
    }
}

/// A frame on screen as shares of the monitor. None = on another one.
pub(super) fn share(r: &RECT, m: &RECT) -> Option<Rect> {
    let (w, h) = ((m.right - m.left).max(1) as f32, (m.bottom - m.top).max(1) as f32);
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let on = cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom;
    let k = |v: i32, o: i32, d: f32| ((v - o) as f32 / d).clamp(0.0, 1.0);
    on.then(|| Rect::new(k(r.left, m.left, w), k(r.top, m.top, h), k(r.right, m.left, w), k(r.bottom, m.top, h)))
}

impl Mission {
    /// It opens: read the desktops and follow them until `close_spaces`.
    pub(super) fn open_spaces(&mut self, elsewhere: Vec<isize>) {
        self.sp.sw = Switch::default();
        // (Without Explorer nothing answers the shortcuts, and the list is an old one.)
        self.sp.watch = if crate::shell::is_shell() { None } else { Watch::new(self.keys_to(), WM_CHANGED) };
        self.sp.elsewhere = elsewhere;
        self.read_spaces();
    }

    pub(super) fn read_spaces(&mut self) {
        self.sp.snap = if self.sp.can() { spaces::read() } else { Snapshot::default() };
        self.sp.shown = self.sp.snap.current_id();
        self.lay_strip();
        // (App Exposé shows no desktops.)
        if self.app.is_none() {
            self.ask_art();
        }
    }

    /// The same desktops on every display: Windows switches them all together.
    fn lay_strip(&mut self) {
        let n = self.sp.snap.list.len();
        for sc in &mut self.screens {
            let m = sc.mon();
            let aspect = (m.right - m.left) as f32 / (m.bottom - m.top).max(1) as f32;
            sc.strip = Strip::new(n, sc.w as f32, aspect, sc.us());
        }
    }

    /// The desktops as they are now. The strip always has as many tiles as the list: it is drawn
    /// from both.
    fn set_snap(&mut self, snap: Snapshot) {
        let same = snap.list.iter().map(|d| d.id).eq(self.sp.snap.list.iter().map(|d| d.id));
        self.sp.snap = snap;
        if !same {
            self.sp.aim = None;
            if !matches!(self.hover, Some((_, Hit::Win(_)))) {
                self.hover = None;
            }
            self.pressed = None;
            self.armed = None;
            self.lay_strip();
        }
    }

    /// The enter is over: a change of the desktops meanwhile found nobody to show it.
    pub(super) fn catch_up(&mut self) {
        if self.sp.can() && !self.sp.sw.busy() && spaces::read() != self.sp.snap {
            self.outdated();
        }
    }

    /// Nothing of it runs on (also when the switch was still under way).
    pub(super) fn close_spaces(&mut self) {
        let sp = &mut self.sp;
        sp.sw.cancel();
        sp.watch = None;
        sp.quiet();
        sp.at = 0;
        sp.under = false;
        sp.arriving = false;
        sp.again = false;
        sp.elsewhere.clear();
        self.arm_deadline();
    }

    /// No switch goes on once Mission Control is closing.
    pub(super) fn stop_switch(&mut self) {
        self.sp.sw.cancel();
        self.sp.aim = None;
        self.arm_deadline();
    }

    fn arm_deadline(&self) {
        unsafe {
            match self.sp.sw.deadline() {
                Some(t) => {
                    SetTimer(Some(self.keys_to()), TIMER, t.saturating_sub(now()).clamp(10, 60_000) as u32, None);
                }
                None => {
                    let _ = KillTimer(Some(self.keys_to()), TIMER);
                }
            }
        }
    }

    fn tell_app(&self, need: usize) {
        unsafe {
            let _ = PostMessageW(Some(self.ctrl), WM_APP_SPACES, WPARAM(need), LPARAM(0));
        }
    }

    /// The desktops changed without us: their windows are other ones now.
    fn outdated(&mut self) {
        if self.app.is_none() {
            self.tell_app(NEED_WINDOWS);
        } else if spaces::read().current_id() != self.sp.shown && self.begin_close(End::Lost) {
            // App Exposé was about the windows on the desktop that is gone.
            self.frames();
        }
    }

    fn ask(&mut self, goal: Goal) {
        // (Nor with a window in the hand: Ctrl may be let go during a drag.)
        if self.app.is_some() || !self.open || self.phase != Phase::Shown || !self.sp.can() || self.sp.sw.busy() || self.drag.is_some() {
            return;
        }
        self.sp.note = None;
        let a = self.sp.sw.start(goal, &self.sp.snap);
        self.act(a);
        self.render_all();
    }

    fn act(&mut self, a: Act) {
        match a {
            // (`press` does that one itself.)
            Act::None | Act::Press(_) => {}
            Act::Ask => self.tell_app(NEED_KEYS),
            Act::Under => {
                // The slide covers the screen: what it uncovers is the desktop, and the windows
                // spread out from there.
                for sc in &mut self.screens {
                    sc.drop_entries();
                }
                self.hover = None;
                self.pressed = None;
                self.sp.under = true;
                self.apply(0.0);
            }
            Act::Arrived => {
                self.sp.arriving = true;
                self.tell_app(NEED_WINDOWS);
            }
            Act::Leave => {
                self.hide();
                self.tell_app(NEED_CLOSED);
                return;
            }
            Act::Stop(w) => {
                log(&format!("mission control: desktop not changed ({w:?})"));
                if unsafe { GetForegroundWindow() } != self.keys_to() {
                    // Something else took over: never fight for the front.
                    if self.begin_close(End::Lost) {
                        self.frames();
                    }
                    return;
                }
                self.sp.note = Some((self.sp.at, say(w)));
                if self.sp.snap.current_id() != self.sp.shown {
                    self.tell_app(NEED_WINDOWS);
                }
                self.render_all();
            }
        }
        self.arm_deadline();
    }

    /// What a click or Return on `h` of display `k` does. Some = close that way.
    pub(super) fn choose(&mut self, k: usize, h: Hit) -> Option<End> {
        self.sp.at = k;
        match h {
            Hit::Win(i) => self.screens[k].entries.get(i).map(|e| End::Pick(e.hwnd)),
            Hit::Space(i) if self.sp.snap.current == Some(i) => Some(End::Cancel),
            Hit::Space(i) => {
                let to = self.sp.snap.list.get(i)?.id;
                self.ask(Goal::Go { to, stay: false });
                None
            }
            Hit::Close(i) => {
                self.close_space(i);
                None
            }
            Hit::Add => {
                self.ask(Goal::New);
                None
            }
        }
    }

    fn close_space(&mut self, i: usize) {
        if let Some(d) = self.sp.snap.list.get(i) {
            let id = d.id;
            self.ask(Goal::Close { id });
        }
    }

    /// Delete on a chosen desktop closes it.
    pub(super) fn delete(&mut self) {
        if let Some((k, Hit::Space(i) | Hit::Close(i))) = self.hover {
            self.sp.at = k;
            self.close_space(i);
        }
    }

    /// Ctrl+← / →: one desktop further. It goes there once the keys are let go (`keys_up`), so
    /// no shortcut is sent while one is held.
    pub(super) fn aim(&mut self, d: isize) {
        let n = self.sp.snap.list.len();
        let Some(cur) = self.sp.snap.current.filter(|_| n > 1 && self.app.is_none() && !self.sp.sw.busy() && self.phase == Phase::Shown) else { return };
        let to = self.sp.aim.unwrap_or(cur).saturating_add_signed(d).min(n - 1);
        if self.sp.aim != Some(to) {
            self.sp.aim = Some(to);
            self.sp.note = None;
            self.sp.at = self.hover.map_or(0, |h| h.0);
            self.render_strips();
        }
    }

    pub(super) fn keys_up(&mut self) {
        if self.sp.aim.is_none() || spaces::modifiers_held() {
            return;
        }
        let to = self.sp.aim.take().and_then(|i| self.sp.snap.list.get(i)).map(|d| d.id);
        if let Some(to) = to {
            self.ask(Goal::Go { to, stay: true });
        }
        self.render_strips();
    }

    pub(super) fn render_strips(&mut self) {
        for k in 0..self.screens.len() {
            let head = self.screens[k].head();
            self.render(k, Some(head));
        }
    }

    /// The pointer moved over the strip of display `k` or off it (the only desktop's + shows there).
    /// true = it changed.
    pub(super) fn set_zone(&mut self, k: usize, on: bool) -> bool {
        let on = on && self.app.is_none();
        let mut changed = false;
        for (i, sc) in self.screens.iter_mut().enumerate() {
            let on = on && i == k;
            changed |= std::mem::replace(&mut sc.zone, on) != on;
        }
        changed
    }

    // ------------------------------------------------------------ the tiles' pictures

    fn ask_art(&mut self) {
        /// A display, its tiles' size, the pictures it has.
        type Job = (RECT, (i32, i32), Vec<String>);
        let jobs: Vec<Job> = self.screens.iter().filter_map(|k| Some((k.mon(), k.strip.tiles.first()?, k))).map(|(m, t, k)| (m, (t.w().round() as i32, t.h().round() as i32), k.pics.iter().map(|p| p.0.clone()).collect())).collect();
        if jobs.is_empty() {
            return;
        }
        if WORKING.swap(true, Ordering::AcqRel) {
            self.sp.again = true;
            return;
        }
        self.sp.again = false;
        let desks: Vec<(Id, Option<String>)> = self.sp.snap.list.iter().map(|d| (d.id, d.wallpaper.clone())).collect();
        let wins = self.sp.elsewhere.clone();
        let to = self.keys_to().0 as isize;
        let started = crate::system::spawn_com("aroot-spaces", false, move || {
            let own: Vec<Option<String>> = desks.iter().map(|d| d.1.clone()).collect();
            let screens = jobs
                .into_iter()
                .map(|(mon, size, known)| {
                    let pics = crate::ui::desktop::wall_tiles(mon, &own, size, &known);
                    ScreenArt { mon, size, pics: desks.iter().zip(pics).map(|(d, (key, px))| (d.0, key, px)).collect() }
                })
                .collect();
            let art = Art { placed: spaces::locate(&wins), screens };
            if let Ok(mut a) = ART.lock() {
                *a = Some(art);
            }
            WORKING.store(false, Ordering::Release);
            unsafe {
                let _ = PostMessageW(Some(HWND(to as *mut _)), WM_ART, WPARAM(0), LPARAM(0));
            }
        });
        if let Err(e) = started {
            WORKING.store(false, Ordering::Release);
            log(&format!("mission control: no thread for the desktops' pictures ({e})"));
        }
    }

    fn take_art(&mut self) {
        let Some(art) = ART.lock().ok().and_then(|mut a| a.take()) else { return };
        if self.phase == Phase::Idle {
            return;
        }
        let snap = &self.sp.snap;
        for sc in &mut self.screens {
            let m = sc.mon();
            sc.placed = art.placed.iter().filter_map(|(id, r)| Some((*id, share(r, &m)?))).collect();
        }
        for a in art.screens {
            let Some(sc) = self.screens.iter_mut().find(|s| s.mon() == a.mon) else { continue };
            let (w, h) = a.size;
            for (id, key, px) in a.pics {
                if let Some(px) = px.filter(|p| p.len() == (w * h) as usize && !sc.pics.iter().any(|k| k.0 == key)) {
                    if let Some(b) = tile_bitmap(&sc.surf.rt, w, h, &px) {
                        sc.pics.push((key.clone(), b));
                    }
                }
                sc.pic_of.retain(|p| p.0 != id);
                sc.pic_of.push((id, key));
            }
            // Only what the desktops of today use is kept for the next time.
            sc.pic_of.retain(|p| snap.index(&p.0).is_some());
            let used = &sc.pic_of;
            sc.pics.retain(|p| used.iter().any(|u| u.1 == p.0));
        }
        if self.sp.again {
            self.ask_art();
        }
        // (The last frame of the enter draws the strip anyway.)
        if self.phase == Phase::Shown && self.open && !self.sp.under && self.app.is_none() {
            self.render_strips();
        }
    }

    // ------------------------------------------------------------ what comes in

    fn changed(&mut self) {
        let Some(w) = &self.sp.watch else { return };
        w.arm();
        if !self.open {
            return;
        }
        let snap = spaces::read();
        if self.sp.sw.busy() {
            let a = self.sp.sw.on_change(&snap, now());
            self.set_snap(snap);
            self.act(a);
            if self.phase == Phase::Shown && self.open && !self.sp.under {
                self.render_all();
            }
        } else if snap != self.sp.snap {
            // Changed by somebody else, or late.
            self.outdated();
        }
    }

    /// Another desktop's windows: Mission Control opens on it again. `front` = the window Windows
    /// activated when it went there.
    fn rebuild(&mut self, wins: Wins, front: HWND) -> Option<HWND> {
        if !self.open || self.phase != Phase::Shown || self.sp.sw.busy() || self.app.is_some() || self.drag.is_some() {
            return None;
        }
        self.sp.elsewhere = wins.elsewhere;
        let was = self.sp.shown;
        self.read_spaces();
        if self.sp.shown != was {
            // The window that was in front stayed behind: a cancel brings back this desktop's own,
            // never one that would make Windows go back there.
            self.prev = front_of(front, &wins.here).or_else(|| front_of(self.prev, &wins.here)).unwrap_or_default();
        }
        self.hover = None;
        self.pressed = None;
        self.given = key_of(&wins.here);
        for (k, sc) in self.screens.iter_mut().enumerate() {
            sc.load(&wins.here, false, k == 0, false);
            sc.raise();
        }
        if std::mem::take(&mut self.sp.under) && !Self::reduce() {
            self.v = 0.0;
            self.start(Phase::Enter(0.0));
            self.render_all();
            self.apply(0.0);
        } else {
            // It stayed on screen (no slide): the windows change in place.
            self.apply(1.0);
            self.point();
            self.render_all();
        }
        Some(self.keys_to())
    }
}

/// `front` when it is one of `here` or belongs to one (a dialog of an app); none otherwise: a game,
/// the desktop, one of our own windows.
fn front_of(front: HWND, here: &[Win]) -> Option<HWND> {
    if front.is_invalid() {
        return None;
    }
    let owner = unsafe { GetAncestor(front, GA_ROOTOWNER) };
    here.iter().any(|w| w.hwnd == front || w.hwnd == owner).then_some(front)
}

pub(super) fn tile_bitmap(rt: &ID2D1RenderTarget, w: i32, h: i32, px: &[u32]) -> Option<ID2D1Bitmap> {
    let props = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    unsafe { rt.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(px.as_ptr() as *const _), (w * 4) as u32, &props) }.ok()
}

/// The overlay's messages for this part. true = handled.
pub(super) fn message(msg: u32, wp: WPARAM) -> bool {
    match msg {
        WM_CHANGED => with(|m| m.changed()),
        WM_ART => with(|m| m.take_art()),
        WM_TIMER if wp.0 == TIMER => with(|m| {
            let a = m.sp.sw.on_time(now());
            m.act(a);
        }),
        _ => return false,
    };
    true
}

/// The app looked (`NEED_KEYS`): press the next shortcut, unless a `game` runs.
pub fn press(game: bool) {
    with(|m| {
        if !m.open {
            return;
        }
        m.set_snap(spaces::read());
        let guard = if game {
            Guard::Game
        } else if !m.sp.sw.pressed() && unsafe { GetForegroundWindow() } != m.keys_to() {
            Guard::Focus
        } else if spaces::modifiers_held() {
            Guard::Held
        } else {
            Guard::Clear
        };
        let mut a = m.sp.sw.send(&m.sp.snap, guard, now());
        if let Act::Press(k) = a {
            if !spaces::press(k) {
                a = m.sp.sw.blocked();
            }
        }
        m.act(a);
    });
}

/// Windows' desktop slide came up or is over (the app watches it for the menu bar).
pub fn slide(up: bool) {
    with(|m| {
        let a = m.sp.sw.on_slide(up, now());
        m.act(a);
    });
}

/// The windows of the desktop in use now (`NEED_WINDOWS`). true = shown, frames may be needed.
pub fn arrived(wins: Wins) -> bool {
    // (Read before the overlay takes the focus back.)
    let front = unsafe { GetForegroundWindow() };
    let fg = with(|m| m.rebuild(wins, front)).flatten();
    if let Some(fg) = fg {
        // Windows gave the focus to a window of that desktop. (Outside the borrow, as in `open`.)
        take_front(fg);
    }
    with(|m| m.sp.arriving = false);
    fg.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_as_shares_of_their_display() {
        let m = RECT { left: 1000, top: 0, right: 3000, bottom: 1000 };
        let r = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        assert_eq!(share(&r(1000, 0, 3000, 1000), &m), Some(Rect::new(0.0, 0.0, 1.0, 1.0)));
        assert_eq!(share(&r(1500, 250, 2000, 500), &m), Some(Rect::new(0.25, 0.25, 0.5, 0.5)));
        // Hanging over the edge: cut. On another display: not here.
        assert_eq!(share(&r(900, -100, 2000, 500), &m), Some(Rect::new(0.0, 0.0, 0.5, 0.5)));
        assert_eq!(share(&r(0, 0, 900, 500), &m), None);
    }

    /// Esc after a switch: back to a window of this desktop, or to none.
    #[test]
    fn esc_goes_to_a_window_of_this_desktop() {
        let h = |v: usize| HWND(v as *mut _);
        let here: Vec<Win> = [0x7FFF_0010, 0x7FFF_0020].map(|v| Win { hwnd: h(v), title: String::new(), app: String::new() }).into();
        assert_eq!(front_of(h(0x7FFF_0020), &here), Some(h(0x7FFF_0020)));
        assert_eq!(front_of(h(0x7FFF_0030), &here), None, "a window that stayed behind");
        assert_eq!(front_of(HWND::default(), &here), None);
        assert_eq!(front_of(h(0x7FFF_0020), &[]), None, "an empty desktop");
    }
}
