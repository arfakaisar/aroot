//! Mission Control: the windows of every display side by side over a dimmed, blurred wallpaper
//! (`mission_hotkey`, default Ctrl+↑; Window > Mission Control; `aroot --mission`), on all displays
//! at once; one with a game is left alone (ADR-045). At its top the strip of Windows' virtual
//! desktops (`spaces.rs`, `strip.rs`, `switch.rs`; ADR-035): click one to go there, + adds one,
//! × closes one. A window dragged onto another display moves there (`drag.rs`).
//!
//! App Exposé (`expose.rs`): the same for one app's windows, the minimized ones in a row below
//! (a Dock icon's menu > Show All Windows; Ctrl+↓ in Mission Control).
//!
//! Windows, for each display (`screen.rs`; created on first use, those of the other displays only
//! while it is open):
//!  - `bg`: the backdrop, DWM's blurred wallpaper through Windows.UI.Composition (no pixels of
//!    ours, no GPU in our process); a plain solid layer when Composition isn't there;
//!  - `fg`: a per-pixel-alpha layered window: the tint, the desktop strip, the selection rim and
//!    the title capsule (software Direct2D, `draw.rs`). The windows are live DWM thumbnails on it;
//!  - `row`: the monitor's last pixel row. No window of ours covers a whole monitor, or the shell
//!    would report a fullscreen app (game mode).
//!
//! The first display's `fg` holds the keyboard for all of them; the others take the mouse without
//! being activated, so going from display to display never costs the focus.
//!
//! Motion: enter 200 ms ease-out (thumbnails travel from the real windows to their slots, the
//! backdrop fades in), exit 170 ms back, then the picked window comes to the front; windows
//! rearrange in 240 ms. Reduce Motion: a crossfade in place. Frames run on the app's paced loop
//! (`App::frame` calls `frame`) and only while something moves; nothing runs while it is open and
//! still, or closed.
//!
//! Safety: thumbnails take window handles only (no process is opened); the app hands in the
//! Dock's windows without listed games. Closed at once in game mode; the hotkey is
//! `RegisterHotKey`, unregistered with the others.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionBrush, Compositor, SpriteVisual};
use windows_numerics::Vector2;

use crate::system::{shell, sysinfo};
use crate::ui::backdrop::Backdrop;
use crate::ui::gfx::*;
use crate::util::log;

mod drag; // a window dragged onto another display
mod draw; // the overlay layer (tint, desktop strip, rim, title capsule)
mod expose; // App Exposé: one app's windows, the minimized ones in a row below
mod layout; // where the windows go
mod screen; // one display: its windows of ours, the thumbnails, drawing
mod spaces; // virtual desktops: the strip's state, going to another one
mod strip; // the desktop strip's geometry and what it shows
mod switch; // the steps to another desktop (pure, tested)
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--mission-render)

pub use expose::AppSet;
use layout::Rect;
use screen::Screen;
#[cfg(aroot_dev)]
pub use shots::render_png;
pub use spaces::{arrived, press, slide, NEED_KEYS, NEED_WINDOWS, WM_APP_SPACES};
use strip::Hit;

/// `RegisterHotKey` id (on the app's control window, which routes WM_HOTKEY here).
pub const HOTKEY_ID: i32 = 0xA240;
/// To the app's control window: wParam 0 = frames are needed, 1 = open or close (`--mission`),
/// or `ASK_*`.
pub const WM_APP_MISSION: u32 = WM_APP + 120;
/// App Exposé for the app of the window in lParam (0 = the app that was in front).
pub const ASK_EXPOSE: usize = 2;
/// Mission Control instead of App Exposé.
pub const ASK_ALL: usize = 3;
/// Its windows changed while it had no time for them: hand them in again (`update`).
pub const ASK_WINDOWS: usize = 4;
/// The macOS shortcut.
pub const DEFAULT_HOTKEY: &str = "ctrl+up";

const CLASS: PCWSTR = w!("arootMission");

// Motion (s), measured on macOS 27 recordings: ≈200 ms in, ≈170 ms out, ease-out, no overshoot.
const ENTER: f32 = 0.20;
const EXIT: f32 = 0.17;
/// The windows rearrange (App Exposé from Mission Control and back, a drop).
const SHIFT: f32 = 0.24;

// Geometry (DIP).
const SIDE: f32 = 88.0;
const BOTTOM: f32 = 72.0;
/// Above the Dock: room for the bottom row's title capsule.
const DOCK_GAP: f32 = 48.0;
const GAP_X: f32 = 48.0;
const GAP_Y: f32 = 60.0;
/// Windows 11 frame corner radius (DIP), scaled down with the window.
const WIN_RADIUS: f32 = crate::ui::radii::DWM_WINDOW;
/// Most windows shown on one display.
const MAX_WINDOWS: usize = 48;

/// Black over the blurred wallpaper (more without the blur).
const TINT: f32 = 0.30;
const TINT_PLAIN: f32 = 0.62;

/// A window the app offers (the Dock's list, games already left out).
pub struct Win {
    pub hwnd: HWND,
    pub title: String,
    pub app: String,
}

/// The windows the app hands in.
#[derive(Default)]
pub struct Wins {
    /// On the desktop in use, on any display.
    pub here: Vec<Win>,
    /// App windows the shell hides, most of them on other desktops (`spaces::hidden_windows`,
    /// games left out).
    pub elsewhere: Vec<isize>,
    /// App Exposé: `here` is this app's windows only, minimized ones included.
    pub app: Option<AppSet>,
}

/// A display to open on: the monitor, its DPI scale, and the Dock's rect when it sits there.
pub struct Space {
    pub mon: RECT,
    pub s: f32,
    pub dock: Option<RECT>,
}

/// What a frame did (`App::frame`).
#[derive(Default)]
pub struct Tick {
    /// More frames needed.
    pub more: bool,
    /// The exit animation ended: bring this window to the front (the overlay hides next frame).
    pub activate: Option<HWND>,
    /// The overlay is gone.
    pub closed: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Idle,
    /// Spreading out, from this value.
    Enter(f32),
    Shown,
    /// Open; the windows go from one arrangement to another.
    Shift,
    /// Going back, from this value.
    Exit(f32),
    /// The exit ended and the window to front was activated: hide on the next frame.
    Closing,
}

/// How it closes: a window picked, cancelled (the previous front window comes back), or the
/// focus went elsewhere (nothing is activated).
#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    Pick(HWND),
    Cancel,
    Lost,
}

struct Mission {
    gfx: Gfx,
    pal: Palette,
    comp: Option<Compositor>,
    /// The displays it is on; the first is the one in use, and stays (hidden) when it is closed.
    screens: Vec<Screen>,
    phase: Phase,
    /// When this phase's motion began: with its first frame (setting up may take a while).
    t0: Option<Instant>,
    /// 0 = windows where they are, 1 = spread out.
    v: f32,
    /// How far the rearrangement is (`Phase::Shift`).
    u: f32,
    open: bool,
    /// Chosen: the display and what on it.
    hover: Option<(usize, Hit)>,
    /// The button went down there (on screen: `press_at`).
    pressed: Option<(usize, Option<Hit>)>,
    press_at: (i32, i32),
    drag: Option<drag::Drag>,
    /// A window was sent to another display: read the frames again.
    moved: bool,
    /// That window, and when: a maximized one comes to the front as it arrives.
    sent: Option<(HWND, Instant)>,
    /// Return or Space is down on this part of a desktop strip.
    armed: Option<(usize, Hit)>,
    /// App Exposé for this app (None = Mission Control).
    app: Option<AppSet>,
    /// The windows it was last handed (`key_of`), and whether others came at a bad moment.
    given: Vec<(isize, bool)>,
    late: bool,
    /// The rearrangement also changes the top: from this app (None = from the desktop strip).
    heads: bool,
    from_app: Option<AppSet>,
    sp: spaces::Spaces,
    /// The window activated at the end.
    end: Option<HWND>,
    prev: HWND,
    ctrl: HWND,
}

thread_local! {
    static ST: RefCell<Option<Mission>> = const { RefCell::new(None) };
    /// (window the hotkey is registered on, last log line)
    static HK: RefCell<(Option<HWND>, String)> = const { RefCell::new((None, String::new())) };
}

fn with<R>(f: impl FnOnce(&mut Mission) -> R) -> Option<R> {
    ST.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

// ---------------------------------------------------------------- public entry points

/// Aroot ends: drop the overlay while the process is still whole (`ui::release`).
pub fn release() {
    let gone = ST.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take()));
    drop(gone);
}

/// Shown (opening, open or closing).
pub fn is_open() -> bool {
    with(|m| m.phase != Phase::Idle).unwrap_or(false)
}

/// It shows one app's windows (App Exposé).
pub fn is_expose() -> bool {
    with(|m| m.open && m.app.is_some()).unwrap_or(false)
}

/// It is going away: the windows are on their way back.
pub fn is_closing() -> bool {
    with(|m| !m.open && matches!(m.phase, Phase::Exit(_))).unwrap_or(false)
}

/// The windows it shows.
pub fn windows() -> Vec<HWND> {
    with(|m| m.screens.iter().flat_map(|s| &s.entries).filter(|e| !e.leaving).map(|e| e.hwnd).collect()).unwrap_or_default()
}

/// One of the overlay's windows.
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|m| m.screens.iter().any(|s| s.owns(h))).unwrap_or(false)
}

/// Open on the displays `on` (the one in use first) with `wins`; `prev` comes back to the front when
/// it is cancelled, `ctrl` (the app's control window) is asked for frames. false = nothing opened.
pub fn open(g: &Gfx, pal: &Palette, bd: Option<&Backdrop>, on: &[Space], wins: Wins, prev: HWND, ctrl: HWND) -> bool {
    let Some(first) = on.first() else { return false };
    let exists = ST.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true));
    if !exists {
        match create(g, pal, bd, first.s) {
            Ok(m) => ST.with(|c| *c.borrow_mut() = Some(m)),
            Err(e) => {
                log(&format!("mission control: cannot create the windows: {e}"));
                return false;
            }
        }
    }
    let Some(fg) = with(|m| m.prepare(pal, bd, on, wins, prev, ctrl)).flatten() else { return false };
    // Outside the borrow: activation sends WM_ACTIVATE back to us.
    take_front(fg);
    true
}

/// While it is open: these windows instead (App Exposé from Mission Control, or back). false = not
/// now.
pub fn show(wins: Wins) -> bool {
    with(|m| m.change(wins)).unwrap_or(false)
}

/// Windows opened or closed while it is open. true = they rearrange.
pub fn update(wins: Wins) -> bool {
    with(|m| m.follow(wins)).unwrap_or(false)
}

/// The shortcut again while it is going away: it opens again from where the windows are. `prev` as
/// for `open`. false = too late.
pub fn reopen(prev: HWND) -> bool {
    let Some(fg) = with(|m| m.turn_back(prev)).flatten() else { return false };
    take_front(fg);
    true
}

fn take_front(fg: HWND) {
    unsafe {
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(fg));
    }
}

/// Close (Esc, the shortcut again, `--mission`): the windows go back, the previous front window
/// stays in front.
pub fn close() {
    finish(End::Cancel);
}

/// Hide at once, nothing activated (game mode, display change, `--ui-hide`).
pub fn hide_now() {
    with(|m| m.hide());
}

/// Where it is: the fastest of its displays sets the pace of its frames.
pub fn on_displays() -> Vec<RECT> {
    with(|m| m.screens.iter().map(|s| RECT { left: s.ox, top: s.oy, right: s.ox + s.w, bottom: s.oy + s.h }).collect()).unwrap_or_default()
}

/// One animation frame (from `App::frame`).
pub fn frame() -> Tick {
    with(|m| m.step()).unwrap_or_default()
}

/// (Un)register the shortcut on `hwnd` (the app's control window). `spec` like "ctrl+up";
/// "" / "off" = none. Logs once when another app holds it.
pub fn register_hotkey(hwnd: HWND, on: bool, spec: &str) {
    HK.with(|hk| {
        let mut hk = hk.borrow_mut();
        if let Some(h) = hk.0.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(h), HOTKEY_ID);
            }
        }
        let spec = spec.trim().to_lowercase();
        if !on || hwnd.is_invalid() || hotkey_off(&spec) {
            return;
        }
        let status = match crate::features::capture::parse_hotkey(&spec) {
            None => format!("mission control: mission_hotkey '{spec}' is not a shortcut (e.g. ctrl+up)"),
            Some((mods, vk)) => unsafe {
                if RegisterHotKey(Some(hwnd), HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                    hk.0 = Some(hwnd);
                    format!("mission control: {spec} opens Mission Control")
                } else {
                    format!("mission control: {spec} is taken by another app; change mission_hotkey in config.ini")
                }
            },
        };
        if status != hk.1 {
            log(&status);
            hk.1 = status;
        }
    });
}

/// `mission_hotkey` switched off?
pub fn hotkey_off(spec: &str) -> bool {
    let s = spec.trim().to_lowercase();
    s.is_empty() || matches!(s.as_str(), "off" | "none" | "false" | "0")
}

/// The shortcut as menus show it ("Ctrl+↑"): Windows key names in the order Win, Ctrl, Alt,
/// Shift, key; arrows as glyphs. None when off or not a shortcut.
pub fn hotkey_label(spec: &str) -> Option<String> {
    if hotkey_off(spec) || crate::features::capture::parse_hotkey(spec).is_none() {
        return None;
    }
    let parts: Vec<String> = spec.split('+').map(|p| p.trim().to_lowercase()).collect();
    let mut out: Vec<String> = Vec::new();
    for m in ["win", "ctrl", "alt", "shift"] {
        if parts.iter().any(|p| p == m || (m == "ctrl" && p == "control")) {
            out.push(match m {
                "win" => "Win",
                "ctrl" => "Ctrl",
                "alt" => "Alt",
                _ => "Shift",
            }
            .into());
        }
    }
    let key = parts.iter().find(|p| !matches!(p.as_str(), "win" | "ctrl" | "control" | "alt" | "shift"))?;
    out.push(match key.as_str() {
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "space" => "Space".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        k => k.to_uppercase(),
    });
    Some(out.join("+"))
}

// ---------------------------------------------------------------- the overlay

fn create(g: &Gfx, pal: &Palette, bd: Option<&Backdrop>, s: f32) -> Result<Mission> {
    let gfx = g.handle();
    let first = unsafe { Screen::create(&gfx, bd.is_some(), s) }?;
    Ok(Mission {
        gfx,
        pal: *pal,
        comp: bd.map(|b| b.compositor()),
        screens: vec![first],
        phase: Phase::Idle,
        t0: None,
        v: 0.0,
        u: 1.0,
        open: false,
        hover: None,
        pressed: None,
        press_at: (0, 0),
        drag: None,
        moved: false,
        sent: None,
        armed: None,
        app: None,
        given: Vec::new(),
        late: false,
        heads: false,
        from_app: None,
        sp: spaces::Spaces::new(),
        end: None,
        prev: HWND::default(),
        ctrl: HWND::default(),
    })
}

/// A window that can come back to the front: shown, not minimized, and on the desktop in use
/// (activating one on another desktop makes Windows go there).
fn can_return(h: HWND) -> bool {
    !h.is_invalid() && unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h)
}

/// The windows handed in, in a fixed order, and which of them are on screen: tells whether the
/// overlay has to look at them again.
fn key_of(wins: &[Win]) -> Vec<(isize, bool)> {
    let shows = |h: HWND| unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h);
    let mut k: Vec<(isize, bool)> = wins.iter().map(|w| (w.hwnd.0 as isize, shows(w.hwnd))).collect();
    k.sort_unstable();
    k
}

/// A picked window that is gone by now: nothing is picked.
fn settled(end: End, there: impl Fn(HWND) -> bool) -> End {
    match end {
        End::Pick(h) if !there(h) => End::Cancel,
        e => e,
    }
}

impl Mission {
    fn reduce() -> bool {
        crate::ui::appearance::reduce_motion()
    }

    /// The window that has the keyboard, the timer and the messages of the workers.
    fn keys_to(&self) -> HWND {
        self.screens.first().map_or(HWND::default(), |s| s.fg)
    }

    /// Have the app run frames.
    fn frames(&self) {
        self.ask_app(0, 0);
    }

    fn ask_app(&self, what: usize, h: isize) {
        unsafe {
            let _ = PostMessageW(Some(self.ctrl), WM_APP_MISSION, WPARAM(what), LPARAM(h));
        }
    }

    /// The desktop strip can be used.
    fn strip_on(&self) -> bool {
        self.app.is_none() && self.sp.can()
    }

    /// Set everything up and show it (returns the window to activate).
    fn prepare(&mut self, pal: &Palette, bd: Option<&Backdrop>, on: &[Space], wins: Wins, prev: HWND, ctrl: HWND) -> Option<HWND> {
        if self.phase != Phase::Idle {
            return None;
        }
        self.pal = *pal;
        self.prev = prev;
        self.ctrl = ctrl;
        if let Some(b) = bd {
            self.comp = Some(b.compositor());
        }
        while self.screens.len() < on.len() {
            match unsafe { Screen::create(&self.gfx, self.comp.is_some(), on[self.screens.len()].s) } {
                Ok(s) => self.screens.push(s),
                Err(e) => {
                    log(&format!("mission control: not on every display: {e}"));
                    break;
                }
            }
        }
        for (sc, sp) in self.screens.iter_mut().zip(on) {
            sc.settle(&self.gfx, self.comp.as_ref(), sp);
        }
        self.app = wins.app;
        self.heads = false;
        self.from_app = None;
        self.open_spaces(wins.elsewhere);
        self.given = key_of(&wins.here);
        self.late = false;
        let app = self.app.is_some();
        for (k, sc) in self.screens.iter_mut().enumerate() {
            sc.load(&wins.here, app, k == 0, false);
        }
        self.ask_icon();
        self.hover = None;
        self.pressed = None;
        self.drag = None;
        self.moved = false;
        self.sent = None;
        self.armed = None;
        self.end = None;
        self.open = true;
        self.v = 0.0;
        self.start(Phase::Enter(0.0));

        // The layers, transparent at first.
        self.render_all();
        self.apply(0.0);
        for sc in &self.screens {
            unsafe {
                let _ = SetWindowPos(sc.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
        let on: Vec<String> = self.screens.iter().map(|s| format!("{} on {}x{} at {:.2}", s.entries.len(), s.w, s.h + 1, s.s)).collect();
        let what = if app { "app exposé" } else { "mission control" };
        log(&format!("{what}: windows: {}; {} desktops", on.join(", "), self.sp.snap.list.len().max(1)));
        Some(self.keys_to())
    }

    /// A phase whose motion begins with its first frame.
    fn start(&mut self, p: Phase) {
        self.phase = p;
        self.t0 = None;
    }

    /// Other windows while it is open: they rearrange, the top changes with them.
    fn change(&mut self, wins: Wins) -> bool {
        if !self.open || self.phase != Phase::Shown || self.drag.is_some() || self.sp.busy() || wins.app.is_some() == self.app.is_some() {
            return false;
        }
        self.from_app = std::mem::replace(&mut self.app, wins.app);
        self.sp.quiet();
        let app = self.app.is_some();
        if app {
            for sc in &mut self.screens {
                sc.icon = None;
                sc.zone = false;
            }
        } else {
            self.sp.elsewhere = wins.elsewhere;
            self.read_spaces();
        }
        self.given = key_of(&wins.here);
        for (k, sc) in self.screens.iter_mut().enumerate() {
            sc.load(&wins.here, app, k == 0, true);
        }
        self.begin_shift(true);
        self.ask_icon();
        self.render_all();
        self.apply(1.0);
        self.frames();
        true
    }

    /// Windows opened or closed meanwhile: what is left closes ranks, what is new joins.
    fn follow(&mut self, wins: Wins) -> bool {
        // (A desktop switch brings its own list.)
        if !self.open || self.sp.busy() || wins.app.is_some() != self.app.is_some() {
            return false;
        }
        let now = key_of(&wins.here);
        if now == self.given {
            return false;
        }
        if self.phase != Phase::Shown || self.drag.is_some() {
            self.late = true;
            return false;
        }
        self.given = now;
        self.sp.elsewhere = wins.elsewhere;
        let app = self.app.is_some();
        for (k, sc) in self.screens.iter_mut().enumerate() {
            sc.load(&wins.here, app, k == 0, true);
        }
        self.begin_shift(true);
        // (The top stays as it is.)
        self.heads = false;
        self.render_all();
        self.apply(1.0);
        true
    }

    /// Going away: back to being open, from where the windows are now.
    fn turn_back(&mut self, prev: HWND) -> Option<HWND> {
        if self.open || !matches!(self.phase, Phase::Exit(_)) || self.sp.busy() {
            return None;
        }
        self.open = true;
        self.end = None;
        self.prev = prev;
        self.sent = None;
        // (Nobody told it about windows that came or went since.)
        self.late = true;
        let app = self.app.is_some();
        for sc in &mut self.screens {
            // (A close in the middle of something else left the slots as they were just then.)
            sc.arrange(app, false);
            sc.raise();
        }
        self.start(Phase::Enter(self.v));
        self.render_all();
        self.apply(self.v);
        Some(self.keys_to())
    }

    /// The windows go from where they were (`Entry::was`) to their slots; `heads` = the top changes
    /// too. Without that nobody joins or leaves: all of them have a place to start from.
    fn begin_shift(&mut self, heads: bool) {
        for sc in &mut self.screens {
            for e in sc.entries.iter_mut().filter(|e| !heads && e.was.is_none()) {
                e.was = Some(e.slot);
            }
        }
        self.heads = heads;
        self.hover = None;
        self.pressed = None;
        self.armed = None;
        self.u = 0.0;
        self.start(Phase::Shift);
    }

    /// The rearrangement is over (at `u` < 1: cut short).
    fn end_shift(&mut self, u: f32) {
        let reduce = Self::reduce();
        for sc in &mut self.screens {
            sc.stand(u, reduce);
            if self.app.is_none() {
                sc.line = None;
                sc.icon = None;
            }
        }
        self.from_app = None;
        self.heads = false;
        self.u = 1.0;
        if std::mem::take(&mut self.moved) {
            for sc in &mut self.screens {
                sc.refresh();
            }
        }
    }

    /// What the pointer rests on now.
    fn point(&mut self) {
        let mut p = POINT::default();
        if unsafe { GetCursorPos(&mut p) }.is_err() {
            return;
        }
        let Some(k) = self.screens.iter().position(|s| s.contains(p.x, p.y)) else { return };
        let (x, y) = (p.x - self.screens[k].ox, p.y - self.screens[k].oy);
        self.hover = self.hit(k, x, y).map(|h| (k, h));
        self.set_zone(k, self.screens[k].in_strip(x, y));
    }

    fn step(&mut self) -> Tick {
        let more = Tick { more: true, ..Default::default() };
        if matches!(self.phase, Phase::Idle | Phase::Shown) {
            return Tick::default();
        }
        // The motion begins now, or a moment ago: this frame already moves.
        let begin = || {
            let now = Instant::now();
            now.checked_sub(Duration::from_millis(6)).unwrap_or(now)
        };
        let t = self.t0.get_or_insert_with(begin).elapsed().as_secs_f32();
        match self.phase {
            Phase::Idle | Phase::Shown => Tick::default(),
            Phase::Enter(from) => {
                if t < ENTER {
                    self.apply(from + (1.0 - from) * ease_out(t / ENTER));
                    return more;
                }
                self.phase = Phase::Shown;
                self.rest();
                Tick::default()
            }
            Phase::Shift => {
                if t < SHIFT {
                    self.u = ease_out(t / SHIFT);
                    self.apply(1.0);
                    if self.heads {
                        self.render_heads();
                    }
                    return more;
                }
                self.end_shift(1.0);
                self.phase = Phase::Shown;
                self.rest();
                Tick::default()
            }
            Phase::Exit(from) => {
                // A close during the enter goes back from where it got to, in less time.
                let t = t / (EXIT * from.clamp(0.4, 1.0));
                if t < 1.0 {
                    self.apply(from * (1.0 - ease_out(t)));
                    return more;
                }
                self.apply(0.0);
                self.phase = Phase::Closing;
                Tick { more: true, activate: self.end, closed: false }
            }
            Phase::Closing => {
                self.hide();
                Tick { more: false, activate: None, closed: true }
            }
        }
    }

    /// Everything stands still again: what the pointer may already rest on shows, and what changed
    /// meanwhile is caught up with.
    fn rest(&mut self) {
        self.apply(1.0);
        self.point();
        self.render_all();
        self.catch_up();
        if std::mem::take(&mut self.late) {
            self.ask_app(ASK_WINDOWS, 0);
        }
    }

    /// Start closing. false = it was not open.
    fn begin_close(&mut self, end: End) -> bool {
        if !self.open {
            return false;
        }
        let end = settled(end, |h| unsafe { IsWindow(Some(h)).as_bool() });
        self.open = false;
        self.pressed = None;
        self.armed = None;
        self.forget_drag();
        self.stop_switch();
        if self.phase == Phase::Shift {
            // From where the windows are now.
            self.end_shift(self.u);
        }
        self.end = match end {
            End::Pick(h) => Some(h),
            End::Cancel => Some(self.prev).filter(|&h| can_return(h)),
            End::Lost => None,
        };
        for sc in &mut self.screens {
            // (A window may have moved since it opened.)
            sc.refresh();
        }
        // The picked window's thumbnail goes on top of the others for the way back.
        if let End::Pick(h) = end {
            for k in 0..self.screens.len() {
                self.raise_thumb(k, h);
            }
        }
        let from = self.v;
        self.start(Phase::Exit(from));
        // Without the rim and the title.
        self.render_all();
        self.apply(from);
        true
    }

    /// The thumbnail of `h` above the others of its display (the last one registered is on top).
    fn raise_thumb(&mut self, k: usize, h: HWND) {
        let sc = &mut self.screens[k];
        if let Some(e) = sc.entries.iter_mut().find(|e| e.hwnd == h) {
            e.unregister();
            if let Ok(t) = unsafe { DwmRegisterThumbnail(sc.fg, h) } {
                e.thumb = t;
            }
        }
    }

    /// Everything off and given back; only the first display's windows are kept for the next time.
    fn hide(&mut self) {
        self.forget_drag();
        unsafe {
            if self.screens.iter().any(|s| s.fg == GetCapture()) {
                let _ = ReleaseCapture();
            }
        }
        self.close_spaces();
        for sc in &mut self.screens {
            sc.clear();
        }
        for sc in self.screens.drain(1..) {
            sc.destroy();
        }
        self.phase = Phase::Idle;
        self.open = false;
        self.hover = None;
        self.pressed = None;
        self.armed = None;
        self.app = None;
        self.from_app = None;
        self.heads = false;
        self.moved = false;
        self.u = 1.0;
        self.v = 0.0;
    }

    // ------------------------------------------------------------ choosing

    /// What is under a point of display `k`'s overlay: a window's slot (with the rim's margin) or
    /// something on the desktop strip.
    fn hit(&self, k: usize, x: i32, y: i32) -> Option<Hit> {
        let sc = &self.screens[k];
        let pad = 4.0 * sc.s;
        let (x, y) = (x as f32, y as f32);
        let win = sc.entries.iter().position(|e| e.slot.inflate(pad).contains(x, y)).map(Hit::Win);
        let hover = self.hover.filter(|h| h.0 == k).map(|h| h.1);
        win.or_else(|| sc.strip.hit(x, y, hover).filter(|_| self.strip_on()))
    }

    fn set_hover(&mut self, h: Option<(usize, Hit)>) {
        if h == self.hover {
            return;
        }
        let was = std::mem::replace(&mut self.hover, h);
        if self.phase == Phase::Shown && self.open {
            // Only what looks different: the one before, and this one.
            let area = |m: &Mission, h: Option<(usize, Hit)>| h.map(|(k, h)| (k, m.screens[k].around(h)));
            let (a, b) = (area(self, was), area(self, h));
            for (k, r) in a.into_iter().chain(b.filter(|_| a != b)) {
                self.render(k, Some(r));
            }
        }
    }

    /// The window nearest to the top at `x` on display `k` (the way down from the strip).
    fn topmost(&self, k: usize, x: f32) -> Option<(usize, Hit)> {
        let es = &self.screens[k].entries;
        let d = |e: &screen::Entry| e.slot.t + (e.slot.cx() - x).abs() * 0.5;
        (0..es.len()).min_by(|&a, &b| d(&es[a]).total_cmp(&d(&es[b]))).map(|i| (k, Hit::Win(i)))
    }

    /// From `r` on display `k` in a direction to a window on another display.
    fn across(&self, k: usize, r: &Rect, dir: (f32, f32)) -> Option<(usize, Hit)> {
        let from = self.screens[k].global(r);
        let all = self.screens.iter().enumerate().filter(|(o, _)| *o != k).flat_map(|(o, s)| s.entries.iter().enumerate().map(move |(i, e)| ((o, Hit::Win(i)), s.global(&e.slot))));
        layout::next(&from, all, dir)
    }

    /// Arrow keys: from window to window, up from the top row into the desktop strip, along it,
    /// and back down; past the last window of a display to the next display.
    fn walk(&mut self, dx: f32, dy: f32) {
        let on = self.strip_on();
        let next = match self.hover {
            None => (0..self.screens.len()).find_map(|k| self.topmost(k, 0.0)).or_else(|| {
                let sc = &self.screens[0];
                on.then(|| (0, sc.strip.nearest(sc.w as f32 / 2.0)))
            }),
            Some((k, Hit::Win(i))) => {
                let sc = &self.screens[k];
                let Some(at) = sc.entries.get(i).map(|e| e.slot) else { return };
                let same = sc.entries.iter().enumerate().filter(|(o, _)| *o != i).map(|(o, e)| (o, e.slot));
                layout::next(&at, same, (dx, dy))
                    .map(|o| (k, Hit::Win(o)))
                    .or_else(|| (on && dy < 0.0).then(|| (k, sc.strip.nearest(at.cx()))))
                    .or_else(|| self.across(k, &at, (dx, dy)))
            }
            Some((k, h)) => {
                let strip = &self.screens[k].strip;
                let at = match h {
                    Hit::Space(i) | Hit::Close(i) => strip.tiles.get(i).copied().unwrap_or_default(),
                    _ => strip.add,
                };
                if dy > 0.0 {
                    self.topmost(k, at.cx()).or_else(|| self.across(k, &at, (dx, dy)))
                } else {
                    let side = (dx != 0.0).then(|| strip.beside(h, dx as isize)).filter(|&b| b != h).map(|b| (k, b));
                    side.or_else(|| self.across(k, &at, (dx, dy)))
                }
            }
        };
        if next.is_some() {
            self.set_hover(next);
        }
    }

    /// Tab: every window, display by display, then every desktop, then the +.
    fn tab(&mut self, back: bool) {
        let mut all: Vec<(usize, Hit)> = Vec::new();
        for (k, s) in self.screens.iter().enumerate() {
            all.extend((0..s.entries.len()).map(|i| (k, Hit::Win(i))));
        }
        if self.strip_on() {
            all.extend((0..self.screens[0].strip.tiles.len()).map(|i| (0, Hit::Space(i))));
            all.push((0, Hit::Add));
        }
        let n = all.len();
        if n == 0 {
            return;
        }
        // (The strip is the same on every display: one round through it is enough.)
        let plain = |(k, h): (usize, Hit)| match h {
            Hit::Win(_) => (k, h),
            Hit::Close(i) => (0, Hit::Space(i)),
            _ => (0, h),
        };
        let at = self.hover.map(plain).and_then(|h| all.iter().position(|a| *a == h));
        let next = match at {
            None => 0,
            Some(i) if back => (i + n - 1) % n,
            Some(i) => (i + 1) % n,
        };
        self.set_hover(Some(all[next]));
    }

    // ------------------------------------------------------------ keys and mouse

    /// Ctrl+↓: App Exposé for the chosen window's app (else the one that was in front); in App
    /// Exposé it closes, as on macOS. Some = close that way.
    fn expose_key(&mut self) -> Option<End> {
        if self.app.is_some() {
            return Some(End::Cancel);
        }
        if self.phase == Phase::Shown {
            let h = match self.hover {
                Some((k, Hit::Win(i))) => self.screens[k].entries.get(i).map_or(0, |e| e.hwnd.0 as isize),
                _ => 0,
            };
            self.ask_app(ASK_EXPOSE, h);
        }
        None
    }

    fn key_down(&mut self, vk: VIRTUAL_KEY, repeat: bool) -> Option<End> {
        if !self.open {
            return None;
        }
        let held = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
        let ctrl = held(VK_CONTROL) && !held(VK_SHIFT) && !held(VK_MENU);
        let dir = match vk {
            // (A window in the hand only goes back to its place.)
            VK_ESCAPE if self.cancel_drag() => return None,
            VK_ESCAPE => return Some(End::Cancel),
            _ if self.drag.is_some() => return None,
            VK_LEFT | VK_RIGHT if held(VK_CONTROL) => {
                if ctrl {
                    self.aim(if vk == VK_LEFT { -1 } else { 1 });
                }
                return None;
            }
            VK_DOWN if ctrl => return if repeat { None } else { self.expose_key() },
            // (While `mission_hotkey` is Ctrl+↑ the app gets this one.)
            VK_UP if ctrl => {
                if self.app.is_some() && !repeat {
                    self.ask_app(ASK_ALL, 0);
                }
                return None;
            }
            // On the desktop strip the key acts when it is let go: no shortcut goes out while
            // it is down, and its repeats don't end up in a window over there.
            VK_RETURN | VK_SPACE if !matches!(self.hover, Some((_, Hit::Win(_)))) => {
                self.armed = if repeat { self.armed } else { self.hover };
                return None;
            }
            VK_RETURN | VK_SPACE => return self.hover.and_then(|(k, h)| self.choose(k, h)),
            VK_DELETE => {
                self.delete();
                return None;
            }
            VK_LEFT => (-1.0, 0.0),
            VK_RIGHT => (1.0, 0.0),
            VK_UP => (0.0, -1.0),
            VK_DOWN => (0.0, 1.0),
            VK_TAB => {
                if self.phase == Phase::Shown {
                    self.tab(held(VK_SHIFT));
                }
                return None;
            }
            _ => return None,
        };
        if self.phase == Phase::Shown {
            self.walk(dir.0, dir.1);
        }
        None
    }

    fn key_up(&mut self, vk: VIRTUAL_KEY) -> Option<End> {
        let armed = self.armed.take().filter(|_| matches!(vk, VK_RETURN | VK_SPACE));
        let end = armed.filter(|&h| self.open && self.hover == Some(h)).and_then(|(k, h)| self.choose(k, h));
        self.keys_up();
        end
    }

    /// true = have the mouse captured: a drag may begin here, and goes on over the other displays.
    fn mouse_down(&mut self, k: usize, x: i32, y: i32) -> bool {
        if self.phase != Phase::Shown || !self.open {
            return false;
        }
        let h = self.hit(k, x, y);
        self.pressed = Some((k, h));
        self.press_at = (x + self.screens[k].ox, y + self.screens[k].oy);
        matches!(h, Some(Hit::Win(_))) && self.can_drag()
    }

    fn mouse_move(&mut self, k: usize, x: i32, y: i32) {
        if (x, y) == self.screens[k].last_mouse {
            return;
        }
        self.screens[k].last_mouse = (x, y);
        let (sx, sy) = (x + self.screens[k].ox, y + self.screens[k].oy);
        if self.drag_to(sx, sy) || self.phase != Phase::Shown || !self.open || !self.screens[k].contains(sx, sy) {
            return;
        }
        let h = self.hit(k, x, y);
        if self.set_zone(k, self.screens[k].in_strip(x, y)) {
            for o in 0..self.screens.len() {
                if self.screens[o].strip.tiles.is_empty() {
                    let head = self.screens[o].head();
                    self.render(o, Some(head));
                }
            }
        }
        self.set_hover(h.map(|h| (k, h)));
    }

    fn mouse_up(&mut self, k: usize, x: i32, y: i32) -> Option<End> {
        if self.drop_at(x + self.screens[k].ox, y + self.screens[k].oy) {
            return None;
        }
        let (at, was) = self.pressed.take()?;
        if at != k || !self.open {
            return None;
        }
        match (was, self.hit(k, x, y)) {
            (Some(a), Some(b)) if a == b => self.choose(k, a),
            (None, None) => Some(End::Cancel),
            _ => None,
        }
    }
}

/// Close as `end` and ask the app for frames.
fn finish(end: End) {
    with(|m| {
        if m.begin_close(end) {
            m.frames();
        }
    });
}

fn mouse_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The display whose layer this is.
    let Some(k) = with(|m| m.screens.iter().position(|s| s.fg == hwnd)).flatten() else {
        match msg {
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            // The last row: a click there is a click on empty space.
            WM_LBUTTONUP => {
                finish(End::Cancel);
                return LRESULT(0);
            }
            WM_DPICHANGED => return LRESULT(0),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    };
    if spaces::message(msg, wp) {
        return LRESULT(0);
    }
    let mut end = None;
    match msg {
        expose::WM_ICON => {
            with(|m| m.take_icon());
        }
        WM_ACTIVATE => {
            // (A desktop switch of ours takes the focus along and brings it back.)
            if k == 0 && (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && !with(|m| m.sp.away()).unwrap_or(false) {
                // Another window took the focus (a Dock click, a notification): close, and leave
                // the focus where it went. (Unless it is the one just dragged to another display:
                // who has it is known in a moment.)
                match with(|m| m.just_sent()) {
                    Some(true) => {
                        let _ = PostMessageW(Some(hwnd), drag::WM_FRONT, WPARAM(0), LPARAM(0));
                    }
                    _ => end = Some(End::Lost),
                }
            }
        }
        drag::WM_FRONT => {
            if with(|m| m.takes_back(GetForegroundWindow())).unwrap_or(false) {
                take_front(hwnd);
            } else if GetForegroundWindow() != hwnd {
                end = Some(End::Lost);
            }
        }
        // The keyboard stays with the first display's layer.
        WM_MOUSEACTIVATE => return LRESULT(if k == 0 { MA_ACTIVATE } else { MA_NOACTIVATE } as isize),
        WM_DPICHANGED => {}
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lp);
            with(|m| m.mouse_move(k, x, y));
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lp);
            if with(|m| m.mouse_down(k, x, y)) == Some(true) {
                SetCapture(hwnd);
            }
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            end = with(|m| m.mouse_up(k, x, y)).flatten();
            // (After the drop: losing the capture gives up a drag.)
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
        }
        WM_CAPTURECHANGED => {
            with(|m| {
                // (Also a press that was no drag yet: the button is no longer ours to follow.)
                if !m.cancel_drag() {
                    m.pressed = None;
                }
            });
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => end = with(|m| m.key_down(VIRTUAL_KEY(wp.0 as u16), lp.0 & (1 << 30) != 0)).flatten(),
        WM_KEYUP | WM_SYSKEYUP => end = with(|m| m.key_up(VIRTUAL_KEY(wp.0 as u16))).flatten(),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    if let Some(e) = end {
        finish(e);
    }
    LRESULT(0)
}

/// Windows from the app, as `open` takes them (title read here).
pub fn win(hwnd: HWND, app: &str) -> Win {
    Win { hwnd, title: sysinfo::window_title(hwnd), app: app.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_is_gone_cannot_be_picked() {
        let (a, b) = (HWND(0x10 as *mut _), HWND(0x20 as *mut _));
        let there = |h: HWND| h == a;
        assert_eq!(settled(End::Pick(a), there), End::Pick(a));
        assert_eq!(settled(End::Pick(b), there), End::Cancel);
        assert_eq!(settled(End::Lost, there), End::Lost);
    }

    #[test]
    fn hotkey_labels() {
        assert_eq!(hotkey_label("ctrl+up").as_deref(), Some("Ctrl+↑"));
        assert_eq!(hotkey_label("shift+ctrl+down").as_deref(), Some("Ctrl+Shift+↓"));
        assert_eq!(hotkey_label("win+alt+m").as_deref(), Some("Win+Alt+M"));
        assert_eq!(hotkey_label("off"), None);
        assert_eq!(hotkey_label("up"), None); // a bare key is no shortcut
        assert!(hotkey_off(" Off "));
        assert!(!hotkey_off("ctrl+up"));
    }
}
