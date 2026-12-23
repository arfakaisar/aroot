//! The app switcher (macOS Command-Tab): hold the trigger (`switcher_hotkey`, default Alt+Tab
//! where Windows lets Aroot register it, else Alt+`), and a glass panel in the middle of the
//! display in use shows every running app, most recently used first, the Dock's grouping. The
//! selection starts on the previous app; Tab / Shift+Tab / ← → move, the key above Tab picks the
//! selected app's next window, Q quits it (the Dock's Quit), H hides it, Esc cancels, and
//! releasing the modifier activates it (the Dock's "activate app": all its windows forward,
//! the last active on top; restored when minimized). A quick tap switches without showing.
//!
//! No hook. The trigger is `RegisterHotKey`; once open, the panel is our own foreground window,
//! so it gets the keys, and the release of the modifier as WM_KEYUP / WM_SYSKEYUP (checked with
//! `GetAsyncKeyState`, which also catches a release that happened before the focus arrived).
//! Chords Windows would act on while the modifier is held (Alt+Esc, Alt+Tab when the trigger
//! is Alt+`) are registered only while the panel is open.
//!
//! Timing: shown ≈120 ms after the chord (a quick tap switches without it), a 100 ms fade in
//! (Reduce Motion: none). One timer, only while open (`TIMER`): the show delay, then the fade
//! frames, then a 250 ms guard that closes the panel if the modifier was let go or the focus
//! went elsewhere without a message reaching us. Nothing runs while it is closed.
//!
//! Safety: never in game mode (the app closes it and unregisters the hotkey with the others);
//! the app hands in the Dock's apps without listed games (by name, no process handle).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::{shell, sysinfo};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;
use crate::ui::icons;
use crate::util::log;

mod draw; // the panel
mod hotkey; // the trigger, the chords held while open, --switcher-probe
mod model; // MRU order, icon fitting, the key state machine (unit tested)
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--switcher-render)

use model::{Key, Machine, Out, Phase};

pub use hotkey::{is_off as hotkey_off, note as hotkey_note, DEFAULT as DEFAULT_HOTKEY};
pub use hotkey::{HOTKEY_ESC, HOTKEY_ID, HOTKEY_REV, HOTKEY_TAB, HOTKEY_TAB_REV};
#[cfg(aroot_dev)]
pub use hotkey::probe;
#[cfg(aroot_dev)]
pub use shots::render_png;

/// To the app's control window: commands are waiting (`take_commands`).
pub const WM_APP_SWITCHER: u32 = WM_APP + 140;
/// To the switcher's own window: icons arrived.
const WM_SW_ICONS: u32 = WM_APP + 141;

const CLASS: PCWSTR = w!("arootSwitcher");
const TIMER: usize = 1;
/// macOS shows Command-Tab after a short hold; a quicker tap switches without it.
const SHOW_DELAY_MS: u32 = 120;
const FADE: f32 = 0.10;
const FRAME_MS: u32 = 10;
const GUARD_MS: u32 = 250;
/// Shadow room around the panel (DIP).
const MARGIN: f32 = 40.0;
/// Icons cached across opens (by source and size) before the cache is emptied.
const CACHE_MAX: usize = 96;

/// A running app the app hands in (the Dock's grouping, games left out).
#[derive(Clone)]
pub struct AppInfo {
    pub key: String,
    pub name: String,
    pub icon: String,
    /// Front window first.
    pub windows: Vec<HWND>,
}

/// What the app must do (WM_APP_SWITCHER, then `take_commands`).
pub enum Cmd {
    /// Activate the app (`win`: just this window, picked with the key above Tab).
    Activate { windows: Vec<HWND>, win: Option<HWND> },
    /// The Dock's Quit: close every window of the app.
    Quit(Vec<HWND>),
    /// Hide the app (minimize its windows, like App menu > Hide).
    Hide(Vec<HWND>),
}

struct Sw {
    gfx: Gfx,
    surf: Surface,
    fonts: draw::Fonts,
    pal: Palette,
    s: f32,
    fg: HWND,
    bg: HWND,
    host: Option<GlassHost>,
    apps: Vec<AppInfo>,
    hidden: Vec<bool>,
    m: Machine,
    geo: model::Geo,
    mon: RECT,
    /// Panel top-left on screen.
    x: i32,
    y: i32,
    margin: f32,
    fade: Option<Instant>,
    ctrl: HWND,
    /// The front window when it opened (Esc gives the focus back to it).
    prev: HWND,
    mods: HOT_KEY_MODIFIERS,
    trigger_vk: u32,
    bitmaps: HashMap<(String, i32), Option<draw::Icon>>,
    squircle: bool,
    loader: Option<icons::IconLoader>,
    pending: Vec<(String, i32)>,
    /// Pointer position when it opened (a pointer resting on the panel selects nothing).
    mouse: (i32, i32),
}

thread_local! {
    static ST: RefCell<Option<Sw>> = const { RefCell::new(None) };
    /// Running apps' keys, the front app first (`note_front`).
    static MRU: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static CMDS: RefCell<Vec<Cmd>> = const { RefCell::new(Vec::new()) };
}

fn with<R>(f: impl FnOnce(&mut Sw) -> R) -> Option<R> {
    ST.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

// ---------------------------------------------------------------- public entry points

/// Quitting (`ui::release`).
pub fn release() {
    drop(ST.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())));
}

/// `key` (a Dock item's key) is now the front app.
pub fn note_front(key: &str) {
    MRU.with(|m| model::note_front(&mut m.borrow_mut(), key));
}

/// `keys` in switcher order (MRU first, then by z-rank `z`): indices into `keys`.
pub fn order(keys: &[&str], z: &[Option<usize>]) -> Vec<usize> {
    MRU.with(|m| model::mru_order(keys, &m.borrow(), z))
}

/// Open (Pending, Shown) and not yet closed.
pub fn is_open() -> bool {
    with(|w| w.m.phase != Phase::Closed).unwrap_or(false)
}

/// One of the switcher's windows.
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|w| h == w.fg || h == w.bg).unwrap_or(false)
}

/// (Un)register the trigger on the app's control window. `shell`: Aroot is the Windows shell.
pub fn register_hotkey(hwnd: HWND, on: bool, spec: &str, shell: bool) {
    hotkey::register(hwnd, on, spec, shell);
}

/// One of the switcher's `RegisterHotKey` ids.
pub fn is_hotkey(id: i32) -> bool {
    matches!(id, HOTKEY_ID | HOTKEY_REV | HOTKEY_ESC | HOTKEY_TAB | HOTKEY_TAB_REV)
}

/// A switcher hotkey while open: move or cancel. false = closed (the app opens it).
pub fn on_hotkey(id: i32) -> bool {
    if !is_open() {
        return false;
    }
    let k = match id {
        HOTKEY_ID | HOTKEY_TAB => Key::Next,
        HOTKEY_REV | HOTKEY_TAB_REV => Key::Prev,
        HOTKEY_ESC => Key::Cancel,
        _ => return true,
    };
    feed(k);
    true
}

/// Open on monitor `mon` (pixels) at scale `s` with `apps` (switcher order: the front app
/// first). `reverse`: opened with Shift. `squircle`: the Dock's uniform icon shape. `ctrl` =
/// the app's control window. false = nothing opened (no apps, no window).
#[allow(clippy::too_many_arguments)]
pub fn open(pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, apps: Vec<AppInfo>, reverse: bool, squircle: bool, ctrl: HWND) -> bool {
    if apps.is_empty() || is_open() {
        return false;
    }
    let Some((mods, vk)) = hotkey::chord() else { return false };
    let exists = ST.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true));
    if !exists {
        match unsafe { create(pal, s) } {
            Ok(w) => ST.with(|c| *c.borrow_mut() = Some(w)),
            Err(e) => {
                log(&format!("app switcher: cannot create the window: {e}"));
                return false;
            }
        }
    }
    let prev = unsafe { GetForegroundWindow() };
    let Some(fg) = with(|w| {
        if std::mem::replace(&mut w.squircle, squircle) != squircle {
            w.bitmaps.clear();
        }
        w.prepare(pal, bd, mon, s, apps, reverse, ctrl, prev, mods, vk)
    })
    .flatten() else {
        return false;
    };
    hotkey::while_open(true);
    // Outside the borrow: activation sends WM_ACTIVATE back to us. The hotkey gave us the
    // right to take the foreground.
    unsafe {
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(fg));
    }
    if unsafe { GetForegroundWindow() } != fg {
        log("app switcher: could not take the keyboard focus; closed");
        hide_now();
        return false;
    }
    // A quick tap: the modifier may be up already (released before the focus arrived).
    if !hotkey::mods_held(mods) {
        feed(Key::ModUp);
    }
    true
}

/// Hide at once, nothing activated (game mode, display change, `--ui-hide`, after a command).
pub fn hide_now() {
    hotkey::while_open(false);
    with(|w| w.hide());
}

/// `hide_now`, and none of its icons stay in memory (a game starts).
pub fn forget() {
    hide_now();
    with(|w| w.bitmaps.clear());
}

/// The apps' icons may be other ones now: load them again the next time it opens.
pub fn icons_changed() {
    with(|w| {
        if w.m.phase == Phase::Closed {
            w.bitmaps.clear();
        }
    });
}

/// What the app must do now.
pub fn take_commands() -> Vec<Cmd> {
    CMDS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

// ---------------------------------------------------------------- the window

unsafe fn create(pal: &Palette, s: f32) -> Result<Sw> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    // The blur behind (never activated), and the panel above it, which takes the keyboard.
    let bg = CreateWindowExW(backdrop::EX_STYLE | base | WS_EX_NOACTIVATE, CLASS, w!("aroot switcher glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let fg = match CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("App Switcher"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None) {
        Ok(h) => h,
        Err(e) => {
            let _ = DestroyWindow(bg);
            return Err(e);
        }
    };
    for h in [bg, fg] {
        shell::exclude_from_peek(h);
    }
    let gfx = crate::ui::dialog::shared_gfx()?;
    let fonts = draw::Fonts::new(&gfx, s)?;
    let surf = Surface::new(&gfx, 1, 1)?;
    Ok(Sw {
        gfx,
        surf,
        fonts,
        pal: *pal,
        s,
        fg,
        bg,
        host: None,
        apps: Vec::new(),
        hidden: Vec::new(),
        m: Machine::default(),
        geo: model::fit(1, 1000.0, s),
        mon: RECT::default(),
        x: 0,
        y: 0,
        margin: (MARGIN * s).ceil(),
        fade: None,
        ctrl: HWND::default(),
        prev: HWND::default(),
        mods: HOT_KEY_MODIFIERS(0),
        trigger_vk: 0,
        bitmaps: HashMap::new(),
        squircle: true,
        loader: None,
        pending: Vec::new(),
        mouse: (i32::MIN, i32::MIN),
    })
}

impl Sw {
    #[allow(clippy::too_many_arguments)]
    fn prepare(&mut self, pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, apps: Vec<AppInfo>, reverse: bool, ctrl: HWND, prev: HWND, mods: HOT_KEY_MODIFIERS, vk: u32) -> Option<HWND> {
        if crate::ui::apptile::Look::new(pal).key() != crate::ui::apptile::Look::new(&self.pal).key() {
            // The tiles follow the theme and the icon style.
            self.bitmaps.clear();
        }
        self.pal = *pal;
        if (s - self.s).abs() > 0.001 {
            if let Ok(f) = draw::Fonts::new(&self.gfx, s) {
                self.fonts = f;
                self.s = s;
                self.margin = (MARGIN * s).ceil();
            }
        }
        self.mon = mon;
        self.ctrl = ctrl;
        self.prev = prev;
        self.mods = mods;
        self.trigger_vk = vk;
        self.apps = apps;
        self.fit();
        let wins: Vec<usize> = self.apps.iter().map(|a| a.windows.len()).collect();
        if !self.m.open(wins, reverse) {
            return None;
        }
        self.hidden = self.apps.iter().map(|a| !a.windows.is_empty() && a.windows.iter().all(|&h| unsafe { IsIconic(h).as_bool() })).collect();
        self.fade = None;
        let mut p = POINT::default();
        let _ = unsafe { GetCursorPos(&mut p) };
        self.mouse = (p.x, p.y);
        self.request_icons();
        // The glass behind (DWM's blur, no live capture), hidden until the panel shows.
        let mut host = GlassHost::new_static(bd, self.bg, pal.dark);
        host.set_look(backdrop::Look::Large);
        host.set_opacity(0.0);
        self.host = Some(host);
        self.render();
        self.present(0.0);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            SetTimer(Some(self.fg), TIMER, SHOW_DELAY_MS, None);
        }
        Some(self.fg)
    }

    /// The row for the current apps on this display (too many: the least recent are left out).
    fn fit(&mut self) {
        let s = self.s;
        let avail = (self.mon.right - self.mon.left) as f32 - 2.0 * model::EDGE * s;
        self.geo = model::fit(self.apps.len(), avail, s);
        self.apps.truncate(self.geo.n);
        self.hidden.truncate(self.geo.n);
        let mw = (self.mon.right - self.mon.left) as f32;
        let mh = (self.mon.bottom - self.mon.top) as f32;
        self.x = self.mon.left + ((mw - self.geo.w) / 2.0).round() as i32;
        self.y = self.mon.top + ((mh - self.geo.h) / 2.0).round() as i32;
    }

    /// The text under the selection: the app's name, or the picked window's title.
    fn label(&self) -> String {
        let Some(a) = self.apps.get(self.m.sel) else { return String::new() };
        if let Some(h) = self.m.win.and_then(|i| a.windows.get(i)) {
            let t = sysinfo::window_title(*h);
            if !t.trim().is_empty() {
                return t.trim().to_string();
            }
        }
        a.name.clone()
    }

    fn render(&mut self) {
        let m = self.margin;
        let _ = self.surf.resize((self.geo.w + 2.0 * m) as i32, (self.geo.h + 2.0 * m) as i32);
        let label = self.label();
        let icons: Vec<String> = self.apps.iter().map(|a| a.icon.clone()).collect();
        let sc = draw::Scene { geo: self.geo, s: self.s, margin: m, sel: self.m.sel, icons: &icons, label: &label, hidden: &self.hidden };
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw::panel(&self.gfx, &rt, &self.fonts, &self.pal, &sc, &self.bitmaps);
            let _ = rt.EndDraw(None, None);
        }
    }

    fn alpha(&self) -> f32 {
        match self.m.phase {
            Phase::Shown => fade_value(self.fade).0,
            _ => 0.0,
        }
    }

    /// Push the pixels and place the glass, at opacity `a`.
    fn present(&mut self, a: f32) {
        let m = self.margin as i32;
        self.surf.present(self.fg, self.x - m, self.y - m, (a * 255.0).round() as u8);
        let (x, y, w, h, r) = (self.x, self.y, self.geo.w as i32, self.geo.h as i32, self.geo.radius);
        if let Some(host) = &mut self.host {
            host.place(x, y, w, h, r, true);
            host.set_opacity(a);
            unsafe {
                // `place` raises the blur window: the panel goes back above it.
                let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
        }
    }

    fn set_alpha(&self, a: f32) {
        Surface::set_alpha(self.fg, (a * 255.0).round() as u8);
        if let Some(h) = &self.host {
            h.set_opacity(a);
        }
    }

    fn redraw(&mut self) {
        self.render();
        let a = self.alpha();
        self.present(a);
    }

    fn show(&mut self) {
        unsafe {
            let _ = ShowWindow(self.bg, SW_SHOWNOACTIVATE);
        }
        if let Some(h) = &self.host {
            h.shown();
        }
        if crate::ui::appearance::reduce_motion() {
            self.fade = None;
            self.set_alpha(1.0);
            self.arm(GUARD_MS);
        } else {
            self.fade = Some(Instant::now());
            self.set_alpha(0.0);
            self.arm(FRAME_MS);
        }
    }

    fn arm(&self, ms: u32) {
        unsafe {
            SetTimer(Some(self.fg), TIMER, ms, None);
        }
    }

    fn hide(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER);
            let _ = ShowWindow(self.fg, SW_HIDE);
            let _ = ShowWindow(self.bg, SW_HIDE);
        }
        self.host = None;
        self.m.phase = Phase::Closed;
        self.fade = None;
        // The icons it just showed stay for the next time; every other one (apps closed long ago,
        // another display's size, one that couldn't be loaded) and the loader's threads go.
        if !self.apps.is_empty() {
            let px = self.geo.icon as i32;
            let apps = &self.apps;
            self.bitmaps.retain(|k, b| b.is_some() && k.1 == px && apps.iter().any(|a| a.icon == k.0));
        }
        self.loader = None;
        self.pending.clear();
        self.apps.clear();
        self.hidden.clear();
        self.surf.release();
    }

    // ------------------------------------------------------------ icons

    fn request_icons(&mut self) {
        let px = self.geo.icon as i32;
        if self.bitmaps.len() > CACHE_MAX {
            self.bitmaps.clear();
        }
        let (fg, fit) = (self.fg, draw::Icon::fit(self.squircle));
        for a in &self.apps {
            let k = (a.icon.clone(), px);
            if a.icon.is_empty() || self.bitmaps.contains_key(&k) || self.pending.contains(&k) {
                continue;
            }
            self.pending.push(k);
            // (Two worker threads, blocked on a channel, until it closes.)
            self.loader.get_or_insert_with(|| icons::IconLoader::new(fg, WM_SW_ICONS)).request_fit(&a.icon, vec![px], fit);
        }
    }

    fn take_icons(&mut self) -> bool {
        let Some(loader) = &self.loader else { return false };
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let mut got = false;
        for r in loader.drain() {
            for (sz, px) in r.px {
                self.pending.retain(|p| !(p.0 == r.req && p.1 == sz));
                let b = px.and_then(|p| draw::Icon::new(&self.gfx, &rt, &self.pal, &p, sz as f32, self.squircle));
                self.bitmaps.insert((r.req.clone(), sz), b);
                got = true;
            }
        }
        got
    }

    // ------------------------------------------------------------ input

    fn hit(&self, sx: i32, sy: i32) -> Option<usize> {
        let (x, y) = ((sx - self.x) as f32, (sy - self.y) as f32);
        (0..self.geo.n).find(|&i| {
            let (l, t, r, b) = self.geo.cell_rect(i);
            x >= l && x < r && y >= t && y < b
        })
    }
}

/// Fade-in progress (0..1) and whether more frames are needed.
fn fade_value(start: Option<Instant>) -> (f32, bool) {
    match start {
        Some(t0) => {
            let t = t0.elapsed().as_secs_f32() / FADE;
            (ease_out(t.min(1.0)), t < 1.0)
        }
        None => (1.0, false),
    }
}

/// Run the state machine on `k` and carry out what it says (outside any borrow when it
/// activates windows or posts).
fn feed(k: Key) {
    let out = with(|w| w.m.key(k)).unwrap_or(Out::Nothing);
    if k == Key::Lost && out == Out::Cancel {
        // The focus went elsewhere: leave it there.
        hide_now();
        return;
    }
    act(out);
}

fn act(out: Out) {
    match out {
        Out::Nothing => {}
        Out::Redraw => {
            with(|w| w.redraw());
        }
        Out::Show => {
            with(|w| {
                w.render();
                w.present(0.0);
                w.show();
            });
        }
        Out::Activate { sel, win } => {
            let cmd = with(|w| {
                let a = w.apps.get(sel)?;
                Some((Cmd::Activate { windows: a.windows.clone(), win: win.and_then(|i| a.windows.get(i).copied()) }, w.ctrl))
            })
            .flatten();
            // The panel stays up until the app has activated (no other window gets the focus in
            // between); the app calls `hide_now` right after.
            match cmd {
                Some((c, ctrl)) => post(c, ctrl),
                None => hide_now(),
            }
        }
        Out::Cancel => {
            // Esc: the app that was in front gets the focus back (first, so no other window is
            // activated in between), then the panel goes.
            let prev = with(|w| w.prev).unwrap_or_default();
            unsafe {
                if !prev.is_invalid() && !owns(prev) && IsWindow(Some(prev)).as_bool() {
                    let _ = SetForegroundWindow(prev);
                }
            }
            hide_now();
        }
        Out::Quit(i) => {
            let r = with(|w| {
                let a = w.apps.get(i)?.clone();
                let alive = w.m.remove(i);
                w.apps.remove(i);
                if i < w.hidden.len() {
                    w.hidden.remove(i);
                }
                if alive {
                    w.fit();
                    w.request_icons();
                    w.redraw();
                }
                Some((a.windows, w.ctrl, alive))
            })
            .flatten();
            if let Some((wins, ctrl, alive)) = r {
                post(Cmd::Quit(wins), ctrl);
                if !alive {
                    hide_now();
                }
            }
        }
        Out::Hide(i) => {
            let r = with(|w| {
                let a = w.apps.get(i)?;
                if let Some(h) = w.hidden.get_mut(i) {
                    *h = true;
                }
                let r = (a.windows.clone(), w.ctrl);
                w.redraw();
                Some(r)
            })
            .flatten();
            if let Some((wins, ctrl)) = r {
                post(Cmd::Hide(wins), ctrl);
            }
        }
    }
}

fn post(c: Cmd, ctrl: HWND) {
    CMDS.with(|q| q.borrow_mut().push(c));
    unsafe {
        let _ = PostMessageW(Some(ctrl), WM_APP_SWITCHER, WPARAM(0), LPARAM(0));
    }
}

/// A key down while open (WM_KEYDOWN / WM_SYSKEYDOWN).
fn key_down(vk: VIRTUAL_KEY) -> Option<Key> {
    let (trigger, mods) = with(|w| (w.trigger_vk, w.mods)).unwrap_or_default();
    let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0 && mods.0 & MOD_SHIFT.0 == 0;
    let above_tab = hotkey::key_above_tab();
    Some(match vk {
        VK_TAB if shift => Key::Prev,
        VK_TAB => Key::Next,
        // The trigger key itself (when it reaches us as a key, e.g. auto-repeat after a hotkey).
        v if v.0 as u32 == trigger && shift => Key::Prev,
        v if v.0 as u32 == trigger => Key::Next,
        VK_RIGHT => Key::Next,
        VK_LEFT => Key::Prev,
        VK_HOME => Key::First,
        VK_END => Key::Last,
        v if v.0 as u32 == above_tab => Key::Windows,
        VK_Q => Key::Quit,
        VK_H => Key::Hide,
        VK_ESCAPE => Key::Cancel,
        VK_RETURN | VK_SPACE => Key::Commit,
        _ => return None,
    })
}

/// A modifier went up (or any key, to be safe): still held?
fn check_mods() {
    let mods = with(|w| (w.m.phase != Phase::Closed).then_some(w.mods)).flatten();
    if let Some(m) = mods {
        if !hotkey::mods_held(m) {
            feed(Key::ModUp);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_fg = ST.with(|c| c.try_borrow().map(|g| g.as_ref().is_some_and(|w| w.fg == hwnd)).unwrap_or(false));
    if !is_fg {
        return match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_DPICHANGED => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        };
    }
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE && is_open() {
                // Another window took the focus (a click elsewhere, a notification, Windows'
                // own switcher): close, and leave the focus where it went.
                feed(Key::Lost);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_ACTIVATE as isize),
        WM_DPICHANGED => LRESULT(0),
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            LRESULT(1)
        }
        WM_TIMER if wp.0 == TIMER => {
            let st = with(|w| (w.m.phase, w.mods, w.fade, w.fg));
            let Some((phase, mods, fade, fg)) = st else { return LRESULT(0) };
            if phase == Phase::Closed {
                let _ = KillTimer(Some(hwnd), TIMER);
                return LRESULT(0);
            }
            if !hotkey::mods_held(mods) {
                feed(Key::ModUp);
                return LRESULT(0);
            }
            if GetForegroundWindow() != fg {
                feed(Key::Lost);
                return LRESULT(0);
            }
            match phase {
                Phase::Pending => feed(Key::Timer),
                _ => {
                    let (a, more) = fade_value(fade);
                    with(|w| {
                        w.set_alpha(a);
                        if !more {
                            w.fade = None;
                            w.arm(GUARD_MS);
                        }
                    });
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if is_open() {
                if let Some(k) = key_down(VIRTUAL_KEY(wp.0 as u16)) {
                    feed(k);
                }
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP => {
            check_mods();
            LRESULT(0)
        }
        // No menu mode on Alt, no beeps on Alt+letter.
        WM_SYSCHAR | WM_CHAR | WM_SYSDEADCHAR | WM_DEADCHAR => LRESULT(0),
        WM_SYSCOMMAND if (wp.0 & 0xFFF0) as u32 == SC_KEYMENU => LRESULT(0),
        WM_MOUSEMOVE => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let sel = with(|w| {
                if w.m.phase != Phase::Shown || (p.x, p.y) == w.mouse {
                    return None;
                }
                w.mouse = (p.x, p.y);
                let i = w.hit(p.x, p.y)?;
                (i != w.m.sel).then_some(i)
            })
            .flatten();
            if let Some(i) = sel {
                with(|w| {
                    w.m.sel = i;
                    w.m.win = None;
                    w.redraw();
                });
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            // Only on the visible panel (it is there, transparent, during the show delay).
            let hit = with(|w| if w.m.phase == Phase::Shown { w.hit(p.x, p.y) } else { None }).flatten();
            if let Some(i) = hit {
                with(|w| {
                    w.m.sel = i;
                    w.m.win = None;
                });
                feed(Key::Commit);
            }
            LRESULT(0)
        }
        WM_SW_ICONS => {
            with(|w| {
                if w.take_icons() && w.m.phase != Phase::Closed {
                    w.redraw();
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
