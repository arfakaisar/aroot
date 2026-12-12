//! Desktop widgets, small size (vault: HIG Widgets): Clock, Calendar, Month, Batteries. They
//! lie on the desktop under every window, like macOS desktop widgets: full colour while the
//! desktop is in front, one colour and dimmed while an app is.
//!
//! Each widget is the usual pair: a glass host (DWM's glass, never the live refraction: see
//! `GlassHost::new_static`) and a layered content window, neither topmost nor activatable, kept
//! at the bottom of the window order (above the desktop itself, which Windows keeps last).
//!
//! Safety (vault: Game and Anti-cheat Safety): nothing here polls. A widget is drawn when its
//! own content changed, on events the app already has: the clock's minute tick, the power
//! notifications, a foreground change. Covered by the front window, it is not drawn at all
//! until that changes. The only timer runs for the frames of a fade or of a dropped widget
//! sliding into its cell. Hidden in game mode with everything else. Nothing is done to
//! Explorer: the widgets are our own top-level windows, never children of the desktop.

use std::cell::RefCell;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

use crate::config::{DeskItem, DeskKind};
use crate::features::CalEvent;
use crate::system::{shell, sysinfo};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::bar::Power;
use crate::ui::gfx::*;
use crate::util::log;

mod draw; // what each widget shows
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--desk-render)

use draw::Fonts;
#[cfg(aroot_dev)]
pub use shots::render_png;

/// Posted to the app's control window: wParam = `DESK_*`, lParam = the widget's kind (its
/// index in `DeskKind::ALL`).
pub const WM_APP_DESK: u32 = WM_APP + 80;
/// A widget was dropped in another cell: save `cells()`.
pub const DESK_MOVED: usize = 1;
/// Right click: the widget's menu.
pub const DESK_MENU: usize = 2;
/// Click: open what the widget stands for.
pub const DESK_OPEN: usize = 3;

const CLASS: PCWSTR = w!("arootDesk");
/// A small macOS widget: 164 pt square, 16 pt between widgets and to the screen edges
/// (measured, vault: HIG Widgets).
pub(crate) const SIZE: f32 = 164.0;
const GAP: f32 = 16.0;
/// Continuous corner of a widget under Liquid Glass.
const RADIUS: f32 = 28.0;
/// Room around the body for the glass shadow.
const MARGIN: f32 = 30.0;
const TIMER_ANIM: usize = 1;
const FRAME_MS: u32 = 15;
/// Full colour <-> dimmed.
const TONE_MS: f32 = 350.0;
/// A dropped widget sliding into its cell.
const SLIDE_MS: f32 = 220.0;

/// A monitor the widgets can be on: the area their grid fills (on the primary: under the menu
/// bar, above the Dock) and its scale.
#[derive(Clone, Copy, PartialEq)]
pub struct Mon {
    pub area: RECT,
    pub s: f32,
}

/// What the app hands over: the widgets to show (none = widgets off) and where they may be.
pub struct Spec<'a> {
    pub items: &'a [DeskItem],
    pub pal: &'a Palette,
    pub bd: Option<&'a Backdrop>,
    /// The primary monitor first.
    pub mons: Vec<Mon>,
    pub events: Vec<CalEvent>,
    /// false in game mode and while the interface is hidden.
    pub visible: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Now {
    year: i64,
    month: u32,
    day: u32,
    /// 0 = Sunday.
    weekday: u32,
    hour: u32,
    minute: u32,
}

/// Everything the widgets show.
#[derive(Clone, Default)]
struct Data {
    now: Now,
    /// Upcoming dates (the Calendar panel's list).
    events: Vec<CalEvent>,
    /// This PC's battery (percent, power state); None = no battery.
    battery: Option<(u8, Power)>,
}

/// (monitor, column from the right edge, row from the top).
type Cell = (usize, i32, i32);

struct Drag {
    /// Pointer and body origin at the press (screen pixels).
    px: i32,
    py: i32,
    ox: i32,
    oy: i32,
    /// Moved far enough to be a drag (else the release is a click).
    moved: bool,
}

struct Widget {
    kind: DeskKind,
    /// The cell config.ini holds, and the one it is in now (on a monitor and in a grid that
    /// exist; two widgets never share one).
    want: DeskItem,
    at: Cell,
    host: GlassHost,
    fg: HWND,
    surf: Surface,
    fonts: Fonts,
    s: f32,
    /// Body top-left on screen (pixels).
    x: i32,
    y: i32,
    /// What the pixels show (`sig`); None = never drawn at this size and look.
    sig: Option<u64>,
    drag: Option<Drag>,
    /// Sliding to its cell: since when, from where.
    slide: Option<(Instant, (i32, i32))>,
}

struct Desk {
    gfx: Gfx,
    pal: Palette,
    mons: Vec<Mon>,
    items: Vec<Widget>,
    data: Data,
    visible: bool,
    /// The desktop is in front: full colour (macOS).
    front: bool,
    /// 0 = full colour .. 1 = one colour, dimmed; `fade` = (from, since) while it changes.
    tone: f32,
    fade: Option<(f32, Instant)>,
    /// Show Desktop (Win+D) raised the desktop over the windows: the widgets are above it.
    raised: bool,
    /// The window the frame timer runs on.
    timer: Option<HWND>,
}

thread_local! {
    static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) };
}

/// Run `f` on the widgets, if there are any (None also while they are busy: our own window
/// calls come back into the window procedure).
fn with<R>(f: impl FnOnce(&mut Desk) -> R) -> Option<R> {
    DESK.with(|c| match c.try_borrow_mut() {
        Ok(mut d) => d.as_mut().map(f),
        Err(_) => None,
    })
}

// ---------------------------------------------------------------- the grid

/// Widget size and gap in pixels at scale `s`.
fn unit(s: f32) -> (i32, i32) {
    ((SIZE * s).round() as i32, (GAP * s).round() as i32)
}

/// Columns and rows that fit on `m` (at least one cell).
fn grid(m: &Mon) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    let fit = |len: i32| ((len - gap) / (sz + gap)).max(1);
    (fit(m.area.right - m.area.left), fit(m.area.bottom - m.area.top))
}

/// Top-left of a cell: columns from the right edge, rows from the top (macOS fills the
/// desktop from the top right).
fn origin(m: &Mon, col: i32, row: i32) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    (m.area.right - gap - sz - col * (sz + gap), m.area.top + gap + row * (sz + gap))
}

/// The cell whose middle is nearest to (cx, cy).
fn nearest(m: &Mon, cx: i32, cy: i32) -> (i32, i32) {
    let (sz, gap) = unit(m.s);
    let (cols, rows) = grid(m);
    let step = (sz + gap) as f32;
    let col = ((m.area.right - gap - sz / 2 - cx) as f32 / step).round() as i32;
    let row = ((cy - (m.area.top + gap + sz / 2)) as f32 / step).round() as i32;
    (col.clamp(0, cols - 1), row.clamp(0, rows - 1))
}

/// The first free cell of monitor `m`: down the right-hand column, then the next one.
fn free(m: usize, taken: &[Cell], mons: &[Mon]) -> Option<Cell> {
    let (cols, rows) = grid(&mons[m]);
    (0..cols).flat_map(|c| (0..rows).map(move |r| (m, c, r))).find(|c| !taken.contains(c))
}

/// Where each widget goes: its cell from config.ini, moved onto a monitor that exists and
/// into its grid; a taken cell gives way to the next free one. config.ini keeps what it says
/// (a monitor that comes back gets its widgets back).
fn resolve(wants: &[DeskItem], mons: &[Mon]) -> Vec<Cell> {
    let mut out: Vec<Cell> = Vec::with_capacity(wants.len());
    for w in wants {
        let m = if (w.mon as usize) < mons.len() { w.mon as usize } else { 0 };
        let (cols, rows) = grid(&mons[m]);
        let mut c = (m, (w.col as i32).min(cols - 1), (w.row as i32).min(rows - 1));
        if out.contains(&c) {
            c = free(m, &out, mons).unwrap_or(c);
        }
        out.push(c);
    }
    out
}

/// Where a widget added now would go on the primary monitor: (column, row).
pub fn free_cell(items: &[DeskItem], mons: &[Mon]) -> (u16, u16) {
    if mons.is_empty() {
        return (0, 0);
    }
    free(0, &resolve(items, mons), mons).map(|(_, c, r)| (c as u16, r as u16)).unwrap_or((0, 0))
}

// ---------------------------------------------------------------- data

fn now() -> Now {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    Now { year: t.wYear as i64, month: t.wMonth as u32, day: t.wDay as u32, weekday: t.wDayOfWeek as u32, hour: t.wHour as u32, minute: t.wMinute as u32 }
}

/// This PC's battery, as the menu bar reads it (one cheap call, only on power events).
fn read_battery() -> Option<(u8, Power)> {
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe {
        if GetSystemPowerStatus(&mut st).is_err() || st.BatteryFlag == 128 || st.BatteryFlag == 255 || st.BatteryLifePercent > 100 {
            return None;
        }
    }
    let power = if st.ACLineStatus != 1 {
        Power::Battery
    } else if st.BatteryFlag & 8 != 0 {
        Power::Charging
    } else {
        Power::Plugged
    };
    Some((st.BatteryLifePercent, power))
}

/// The desktop is the front window (None: nothing or a window of ours is, which says nothing).
fn desktop_front() -> Option<bool> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || sysinfo::window_pid(fg) == GetCurrentProcessId() {
            return None;
        }
        Some(is_desktop(fg))
    }
}

fn is_desktop(h: HWND) -> bool {
    matches!(sysinfo::class_name(h).as_str(), "Progman" | "WorkerW")
}

/// What a widget's picture depends on: it is drawn again only when this changes.
fn sig(kind: DeskKind, data: &Data, look: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    look.hash(&mut h);
    let n = &data.now;
    match kind {
        DeskKind::Clock => (n.hour % 12, n.minute).hash(&mut h),
        DeskKind::Calendar => {
            (n.year, n.month, n.day).hash(&mut h);
            for e in data.events.iter().take(4) {
                (&e.what, &e.label, e.days, e.approx).hash(&mut h);
            }
        }
        DeskKind::Month => (n.year, n.month, n.day).hash(&mut h),
        DeskKind::Batteries => data.battery.map(|(p, w)| (p, w as u8)).hash(&mut h),
    }
    h.finish()
}

fn kind_index(k: DeskKind) -> isize {
    DeskKind::ALL.iter().position(|x| *x == k).unwrap_or(0) as isize
}

/// The kind a `WM_APP_DESK` message is about.
pub fn kind_at(lp: isize) -> Option<DeskKind> {
    DeskKind::ALL.get(lp as usize).copied()
}

// ---------------------------------------------------------------- windows

unsafe fn create(gfx: &Gfx, pal: &Palette, bd: Option<&Backdrop>, want: DeskItem) -> Result<Widget> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    // Fails once the class exists: fine.
    RegisterClassExW(&wc);
    // Tool windows (not in Alt+Tab or on a taskbar) that never take the focus; not topmost.
    let base = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
    let bg = CreateWindowExW(glass_ex | base, CLASS, w!("aroot widget glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let made = (|| -> Result<(HWND, Surface, Fonts)> {
        let title = HSTRING::from(format!("aroot widget {}", want.kind.key()));
        let fg = CreateWindowExW(WS_EX_LAYERED | base, CLASS, &title, WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
        match Surface::new(gfx, 1, 1).and_then(|s| Ok((s, Fonts::new(gfx, 1.0)?))) {
            Ok((s, f)) => Ok((fg, s, f)),
            Err(e) => {
                let _ = DestroyWindow(fg);
                Err(e)
            }
        }
    })();
    let (fg, surf, fonts) = match made {
        Ok(m) => m,
        Err(e) => {
            let _ = DestroyWindow(bg);
            return Err(e);
        }
    };
    // Still there while Windows peeks at the desktop.
    shell::exclude_from_peek(bg);
    shell::exclude_from_peek(fg);
    let host = GlassHost::new_static(bd, bg, pal.dark);
    Ok(Widget { kind: want.kind, want, at: (0, 0, 0), host, fg, surf, fonts, s: 1.0, x: 0, y: 0, sig: None, drag: None, slide: None })
}

impl Widget {
    fn destroy(self) {
        unsafe {
            let _ = DestroyWindow(self.fg);
            let bg = self.host.hwnd;
            drop(self.host);
            let _ = DestroyWindow(bg);
        }
    }

    /// The body on screen.
    fn body(&self) -> RECT {
        let sz = unit(self.s).0;
        RECT { left: self.x, top: self.y, right: self.x + sz, bottom: self.y + sz }
    }
}

impl Desk {
    fn new(pal: &Palette) -> Result<Desk> {
        let front = desktop_front().unwrap_or(true);
        Ok(Desk {
            gfx: crate::ui::dialog::shared_gfx()?,
            pal: *pal,
            mons: Vec::new(),
            items: Vec::new(),
            data: Data::default(),
            visible: false,
            front,
            tone: if front { 0.0 } else { 1.0 },
            fade: None,
            raised: false,
            timer: None,
        })
    }

    fn find(&self, fg: HWND) -> Option<usize> {
        self.items.iter().position(|w| w.fg == fg)
    }

    fn owns(&self, h: HWND) -> bool {
        self.items.iter().any(|w| w.fg == h || w.host.hwnd == h)
    }

    /// On the widget itself, not on the shadow around it (which is part of the window).
    fn on_body(&self, i: usize, p: POINT) -> bool {
        let b = self.items[i].body();
        p.x >= b.left && p.x < b.right && p.y >= b.top && p.y < b.bottom
    }

    fn target(&self, i: usize) -> (i32, i32) {
        let (m, col, row) = self.items[i].at;
        origin(&self.mons[m], col, row)
    }

    /// The widget takes its monitor's scale (fonts and size; drawn again).
    fn fit(&mut self, i: usize) {
        let s = self.mons[self.items[i].at.0].s;
        let w = &mut self.items[i];
        if (s - w.s).abs() > 0.001 {
            if let Ok(f) = Fonts::new(&self.gfx, s) {
                w.fonts = f;
                w.s = s;
                w.sig = None;
            }
        }
    }

    fn move_to(&mut self, i: usize, x: i32, y: i32) {
        let w = &mut self.items[i];
        (w.x, w.y) = (x, y);
        let (sz, m) = (unit(w.s).0, (MARGIN * w.s).ceil() as i32);
        w.host.place(x, y, sz, sz, RADIUS * w.s, false);
        unsafe {
            let _ = SetWindowPos(w.fg, None, x - m, y - m, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// The front window's rect while an app is in front: a widget wholly under it is not
    /// drawn (nobody sees it) until the front window changes or the next event looks again.
    fn cover(&self) -> Option<RECT> {
        if self.front {
            return None;
        }
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_invalid() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() || sysinfo::is_shell_window(fg) || sysinfo::window_pid(fg) == GetCurrentProcessId() {
                return None;
            }
            let mut r = RECT::default();
            GetWindowRect(fg, &mut r).ok().map(|_| r)
        }
    }

    /// Draw widget `i` if its picture changed and it can be seen.
    fn draw(&mut self, i: usize, cover: Option<RECT>) {
        let Desk { gfx, pal, data, items, tone, .. } = self;
        let w = &mut items[i];
        let look = pal.look_key() ^ ((tone.to_bits() as u64) << 32) ^ w.s.to_bits() as u64;
        let key = sig(w.kind, data, look);
        if w.sig == Some(key) {
            return;
        }
        let b = w.body();
        if w.sig.is_some() && cover.is_some_and(|c| c.left <= b.left && c.top <= b.top && c.right >= b.right && c.bottom >= b.bottom) {
            return;
        }
        let (s, sz) = (w.s, unit(w.s).0 as f32);
        let m = (MARGIN * s).ceil();
        let side = (sz + 2.0 * m) as i32;
        if w.surf.resize(side, side).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*w.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let body = rf(m, m, m + sz, m + sz);
            draw_glass_as(Glass::Regular, gfx, &rt, body, RADIUS * s, s, pal, pal.menu_glass, true);
            draw::widget(gfx, &rt, &w.fonts, pal, s, w.kind, data, *tone, body);
            let _ = rt.EndDraw(None, None);
        }
        w.surf.present(w.fg, w.x - m as i32, w.y - m as i32, 255);
        w.sig = Some(key);
    }

    /// Draw what changed (and is not covered).
    fn refresh(&mut self) {
        if !self.visible {
            return;
        }
        let cover = self.cover();
        for i in 0..self.items.len() {
            self.draw(i, cover);
        }
    }

    fn animate(&mut self) {
        if self.timer.is_none() {
            if let Some(w) = self.items.first() {
                unsafe {
                    SetTimer(Some(w.fg), TIMER_ANIM, FRAME_MS, None);
                }
                self.timer = Some(w.fg);
            }
        }
    }

    fn stop_timer(&mut self) {
        if let Some(h) = self.timer.take() {
            unsafe {
                let _ = KillTimer(Some(h), TIMER_ANIM);
            }
        }
    }

    /// One frame of the fade and of the slides; the timer ends with them.
    fn tick(&mut self) {
        let mut more = false;
        if let Some((from, t0)) = self.fade {
            let t = (t0.elapsed().as_secs_f32() * 1000.0 / TONE_MS).min(1.0);
            let to = if self.front { 0.0 } else { 1.0 };
            self.tone = from + (to - from) * (t * t * (3.0 - 2.0 * t));
            if t >= 1.0 {
                self.tone = to;
                self.fade = None;
            } else {
                more = true;
            }
            self.refresh();
        }
        for i in 0..self.items.len() {
            let Some((t0, from)) = self.items[i].slide else { continue };
            let t = (t0.elapsed().as_secs_f32() * 1000.0 / SLIDE_MS).min(1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            let (tx, ty) = self.target(i);
            let at = |a: i32, b: i32| a + ((b - a) as f32 * e).round() as i32;
            self.move_to(i, at(from.0, tx), at(from.1, ty));
            if t >= 1.0 {
                self.items[i].slide = None;
            } else {
                more = true;
            }
        }
        if !more {
            self.stop_timer();
        }
    }

    /// The desktop came to the front or an app did: fade to full colour or to the dimmed look.
    fn set_front(&mut self, front: bool) {
        if front == self.front {
            return;
        }
        self.front = front;
        let to = if front { 0.0 } else { 1.0 };
        if !self.visible || crate::ui::appearance::reduce_motion() {
            self.tone = to;
            self.fade = None;
        } else {
            self.fade = Some((self.tone, Instant::now()));
            self.animate();
        }
    }

    /// Show Desktop (Win+D) lays a desktop window over every window, the widgets included:
    /// is there one above them?
    fn desktop_above(&self) -> bool {
        let Some(w) = self.items.first() else { return false };
        let b = w.body();
        unsafe {
            let mut h = GetWindow(w.fg, GW_HWNDPREV);
            let mut n = 0;
            while let Ok(x) = h {
                if x.is_invalid() || n > 4000 {
                    break;
                }
                let mut r = RECT::default();
                if IsWindowVisible(x).as_bool() && is_desktop(x) && GetWindowRect(x, &mut r).is_ok() && r.left <= b.left && r.top <= b.top && r.right >= b.right && r.bottom >= b.bottom {
                    return true;
                }
                h = GetWindow(x, GW_HWNDPREV);
                n += 1;
            }
        }
        false
    }

    /// Where the widgets are in the window order: last (just above the desktop), or, while
    /// Show Desktop has the desktop over the windows, at the bottom of the topmost windows
    /// (under the Dock, the menu bar and their menus).
    fn layer(&mut self, raise: bool) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            if raise {
                for w in &self.items {
                    let _ = SetWindowPos(w.host.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                }
                // The last topmost window that is not a widget: they go right under it.
                let mut last = None;
                let mut h = GetTopWindow(None);
                let mut n = 0;
                while let Ok(x) = h {
                    if x.is_invalid() || n > 4000 || GetWindowLongW(x, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0 {
                        break;
                    }
                    if !self.owns(x) {
                        last = Some(x);
                    }
                    h = GetWindow(x, GW_HWNDNEXT);
                    n += 1;
                }
                if let Some(after) = last {
                    for w in &self.items {
                        let _ = SetWindowPos(w.host.hwnd, Some(after), 0, 0, 0, 0, flags);
                    }
                }
            } else {
                for w in &self.items {
                    if self.raised {
                        let _ = SetWindowPos(w.host.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                    }
                    // The content window is owned by the glass: it stays right above it.
                    let _ = SetWindowPos(w.host.hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
                }
            }
        }
        self.raised = raise;
    }

    fn show(&mut self, on: bool) {
        if on == self.visible {
            return;
        }
        self.visible = on;
        if on {
            self.data.now = now();
            self.data.battery = read_battery();
            if let Some(f) = desktop_front() {
                self.front = f;
            }
            self.tone = if self.front { 0.0 } else { 1.0 };
            for i in 0..self.items.len() {
                // Whatever was missed while hidden: drawn before it shows, covered or not.
                self.items[i].sig = None;
                self.draw(i, None);
            }
            // New windows go under the others; a relayout during Show Desktop leaves them up.
            self.layer(self.raised);
            for w in &self.items {
                unsafe {
                    let _ = ShowWindow(w.host.hwnd, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(w.fg, SW_SHOWNOACTIVATE);
                }
            }
        } else {
            // Nothing keeps running while hidden: the fade and the slides end where they lead.
            self.stop_timer();
            self.fade = None;
            self.tone = if self.front { 0.0 } else { 1.0 };
            for i in 0..self.items.len() {
                let w = &mut self.items[i];
                let moving = w.slide.take().is_some() | w.drag.take().is_some();
                if moving {
                    let (x, y) = self.target(i);
                    self.move_to(i, x, y);
                }
            }
            for w in &self.items {
                unsafe {
                    let _ = ShowWindow(w.fg, SW_HIDE);
                    let _ = ShowWindow(w.host.hwnd, SW_HIDE);
                }
            }
            if self.raised {
                self.layer(false);
            }
        }
    }

    /// The widgets config.ini lists, on the monitors there are.
    fn apply(&mut self, spec: Spec) {
        self.pal = *spec.pal;
        self.mons = spec.mons;
        self.data.events = spec.events;
        self.data.now = now();
        self.data.battery = read_battery();
        // Gone from the list: closed.
        let (keep, gone): (Vec<Widget>, Vec<Widget>) = std::mem::take(&mut self.items).into_iter().partition(|w| spec.items.iter().any(|it| it.kind == w.kind));
        self.items = keep;
        for w in gone {
            if self.timer == Some(w.fg) {
                self.stop_timer();
            }
            w.destroy();
        }
        for it in spec.items {
            match self.items.iter_mut().find(|w| w.kind == it.kind) {
                Some(w) => w.want = *it,
                None => match unsafe { create(&self.gfx, &self.pal, spec.bd, *it) } {
                    Ok(w) => self.items.push(w),
                    Err(e) => log(&format!("widget {}: cannot create the window: {e}", it.kind.key())),
                },
            }
        }
        // config.ini's order (the first of two widgets wanting one cell keeps it).
        self.items.sort_by_key(|w| spec.items.iter().position(|it| it.kind == w.kind));
        let wants: Vec<DeskItem> = self.items.iter().map(|w| w.want).collect();
        let cells = resolve(&wants, &self.mons);
        let dark = self.pal.dark;
        for (i, at) in cells.into_iter().enumerate() {
            let w = &mut self.items[i];
            w.at = at;
            w.host.set_dark(dark);
            w.slide = None;
            w.drag = None;
            // The look may be new (Reload, a setting): drawn again.
            w.sig = None;
            self.fit(i);
            let (x, y) = self.target(i);
            self.move_to(i, x, y);
        }
        if spec.visible {
            // As if hidden (new windows are): `show` draws, orders and shows every one.
            self.visible = false;
            self.show(true);
        } else {
            self.show(false);
        }
        if self.fade.is_some() {
            self.animate();
        }
    }

    fn press(&mut self, fg: HWND, p: POINT) -> bool {
        let Some(i) = self.find(fg) else { return false };
        if !self.on_body(i, p) {
            return false;
        }
        let w = &mut self.items[i];
        // Caught while sliding: it goes on from where it is.
        w.slide = None;
        w.drag = Some(Drag { px: p.x, py: p.y, ox: w.x, oy: w.y, moved: false });
        true
    }

    fn drag_to(&mut self, fg: HWND, p: POINT) {
        let Some(i) = self.find(fg) else { return };
        let w = &mut self.items[i];
        let Some(d) = &mut w.drag else { return };
        let (dx, dy) = (p.x - d.px, p.y - d.py);
        if !d.moved && dx.abs().max(dy.abs()) as f32 > 4.0 * w.s {
            d.moved = true;
        }
        if d.moved {
            let (x, y) = (d.ox + dx, d.oy + dy);
            self.move_to(i, x, y);
        }
    }

    /// The button came up (or the capture went away, `lost`): a drag drops the widget in the
    /// nearest cell, anything else was a click.
    fn release(&mut self, fg: HWND, lost: bool) -> Option<usize> {
        let i = self.find(fg)?;
        let d = self.items[i].drag.take()?;
        if d.moved {
            self.drop_at(i);
            Some(DESK_MOVED)
        } else if lost {
            None
        } else {
            Some(DESK_OPEN)
        }
    }

    /// Widget `i` was let go: into the nearest cell of the monitor it is over. A widget
    /// already there takes the cell this one came from.
    fn drop_at(&mut self, i: usize) {
        let b = self.items[i].body();
        let (cx, cy) = ((b.left + b.right) / 2, (b.top + b.bottom) / 2);
        let dist = |m: &Mon| {
            let dx = (m.area.left - cx).max(cx - m.area.right).max(0) as i64;
            let dy = (m.area.top - cy).max(cy - m.area.bottom).max(0) as i64;
            dx * dx + dy * dy
        };
        let m = (0..self.mons.len()).min_by_key(|&k| dist(&self.mons[k])).unwrap_or(0);
        let (col, row) = nearest(&self.mons[m], cx, cy);
        let (old, new) = (self.items[i].at, (m, col, row));
        let other = (0..self.items.len()).find(|&j| j != i && self.items[j].at == new);
        self.items[i].at = new;
        if let Some(j) = other {
            self.items[j].at = old;
        }
        let still = crate::ui::appearance::reduce_motion();
        for k in [Some(i), other].into_iter().flatten() {
            let w = &mut self.items[k];
            w.want = DeskItem { kind: w.kind, mon: w.at.0 as u8, col: w.at.1 as u16, row: w.at.2 as u16 };
            let from = (w.x, w.y);
            // Another monitor may have another scale: redrawn at it, where it is.
            self.fit(k);
            self.draw(k, None);
            let to = self.target(k);
            if still || from == to {
                self.move_to(k, to.0, to.1);
            } else {
                self.items[k].slide = Some((Instant::now(), from));
                self.animate();
            }
        }
    }
}

// ---------------------------------------------------------------- the app's side

/// Show the widgets the settings ask for (none: close them all), on the current monitors.
pub fn sync(spec: Spec) {
    if spec.items.is_empty() || spec.mons.is_empty() {
        close();
        return;
    }
    DESK.with(|c| {
        let Ok(mut c) = c.try_borrow_mut() else { return };
        if c.is_none() {
            match Desk::new(spec.pal) {
                Ok(d) => *c = Some(d),
                Err(e) => log(&format!("widgets: {e}")),
            }
        }
        if let Some(d) = c.as_mut() {
            d.apply(spec);
        }
    });
}

/// Close every widget (widgets off, quitting).
pub fn close() {
    let d = DESK.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take()));
    if let Some(mut d) = d {
        d.stop_timer();
        for w in d.items.drain(..) {
            w.destroy();
        }
    }
}

/// One of the widgets' windows (the app treats them as its own, not as a front app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && DESK.with(|c| c.try_borrow().map(|d| d.as_ref().is_some_and(|d| d.owns(h))).unwrap_or(false))
}

/// A widget of this kind is on the desktop.
pub fn has(kind: DeskKind) -> bool {
    DESK.with(|c| c.try_borrow().map(|d| d.as_ref().is_some_and(|d| d.items.iter().any(|w| w.kind == kind))).unwrap_or(false))
}

/// Game mode, `--ui-hide`: hidden with everything else (no timer, no drawing), then back.
pub fn show(on: bool) {
    with(|d| d.show(on));
}

/// The front window changed (the app's foreground event): full colour for the desktop,
/// dimmed for an app; and whatever the old front window covered is drawn if it is behind.
pub fn foreground() {
    let Some(desktop) = desktop_front() else { return };
    with(|d| {
        if d.visible {
            // Show Desktop (Win+D): above the raised desktop while it lasts.
            if desktop && !d.raised && d.desktop_above() {
                d.layer(true);
            } else if !desktop && d.raised {
                d.layer(false);
            }
        }
        d.set_front(desktop);
        d.refresh();
    });
}

/// The clock's minute tick: the time, the date, the upcoming dates.
pub fn minute(events: Option<Vec<CalEvent>>) {
    with(|d| {
        d.data.now = now();
        if let Some(e) = events {
            d.data.events = e;
        }
        d.refresh();
    });
}

/// A power notification (battery level, adapter): the Batteries widget.
pub fn power() {
    with(|d| {
        // Hidden (game mode): nothing is read; showing them again reads it.
        if !d.visible {
            return;
        }
        let b = read_battery();
        if b != d.data.battery {
            d.data.battery = b;
            d.refresh();
        }
    });
}

/// Something may have uncovered a widget that was not drawn meanwhile (a window was moved).
pub fn refresh() {
    with(|d| d.refresh());
}

/// Theme, accent, transparency or contrast changed.
pub fn set_palette(pal: &Palette) {
    with(|d| {
        d.pal = *pal;
        for w in d.items.iter_mut() {
            w.host.set_dark(pal.dark);
            w.sig = None;
        }
        if d.visible {
            for i in 0..d.items.len() {
                d.draw(i, None);
            }
        }
    });
}

/// DWM restart / display change: the glass again.
pub fn recover(bd: Option<&Backdrop>) {
    with(|d| {
        for i in 0..d.items.len() {
            d.items[i].host.recover(bd);
            let (x, y) = (d.items[i].x, d.items[i].y);
            d.move_to(i, x, y);
        }
    });
}

/// Every widget's cell, for config.ini (after a drag).
pub fn cells() -> Vec<DeskItem> {
    with(|d| d.items.iter().map(|w| w.want).collect()).unwrap_or_default()
}

fn post(what: usize, kind: Option<DeskKind>) {
    unsafe {
        let _ = PostMessageW(Some(crate::app::ctrl_hwnd()), WM_APP_DESK, WPARAM(what), LPARAM(kind.map(kind_index).unwrap_or(-1)));
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Never the active window: a click on a widget leaves the front app where it is.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => return LRESULT(0),
        WM_TIMER if wp.0 == TIMER_ANIM => {
            with(|d| d.tick());
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            if with(|d| d.press(hwnd, p)) == Some(true) {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let mut p = POINT::default();
            if GetCursorPos(&mut p).is_ok() {
                with(|d| d.drag_to(hwnd, p));
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            // Taken before the capture goes (WM_CAPTURECHANGED then finds no drag).
            let out = with(|d| (d.release(hwnd, false), d.find(hwnd).map(|i| d.items[i].kind)));
            let _ = ReleaseCapture();
            if let Some((Some(what), kind)) = out {
                post(what, kind);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // The mouse was taken away mid-drag (Alt+Tab, a system dialog): dropped there.
            if lp.0 != hwnd.0 as isize {
                if let Some(Some(what)) = with(|d| d.release(hwnd, true)) {
                    post(what, None);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            if let Some(Some(kind)) = with(|d| d.find(hwnd).filter(|&i| d.on_body(i, p)).map(|i| d.items[i].kind)) {
                post(DESK_MENU, Some(kind));
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(w: i32, h: i32, s: f32) -> Mon {
        Mon { area: RECT { left: 0, top: 24, right: w, bottom: h }, s }
    }

    #[test]
    fn cells_fill_from_the_top_right() {
        let m = mon(1920, 1080, 1.0);
        assert_eq!(origin(&m, 0, 0), (1920 - 16 - 164, 24 + 16));
        assert_eq!(origin(&m, 1, 2), (1920 - 16 - 164 - 180, 24 + 16 + 360));
        // 1920 wide: 10 columns of 180 after the first gap; 1056 high: 5 rows.
        assert_eq!(grid(&m), (10, 5));
        // A screen smaller than a widget still has one cell.
        assert_eq!(grid(&mon(120, 100, 1.0)), (1, 1));
    }

    #[test]
    fn a_dropped_widget_lands_in_the_nearest_cell() {
        for s in [1.0, 1.25, 1.5, 2.0] {
            let m = mon(2560, 1440, s);
            let (sz, _) = unit(s);
            let (cols, rows) = grid(&m);
            for (c, r) in [(0, 0), (1, 0), (2, 3.min(rows - 1)), (cols - 1, rows - 1)] {
                let (x, y) = origin(&m, c, r);
                assert_eq!(nearest(&m, x + sz / 2, y + sz / 2), (c, r));
                // A third of a cell off is still that cell.
                assert_eq!(nearest(&m, x + sz / 2 + sz / 3, y + sz / 2 - sz / 3), (c, r));
            }
            // Past the edges: the outermost cell.
            assert_eq!(nearest(&m, 5000, -300), (0, 0));
            assert_eq!(nearest(&m, -300, 5000), (cols - 1, rows - 1));
        }
    }

    #[test]
    fn widgets_never_share_a_cell_and_stay_on_a_monitor() {
        let mons = [mon(1920, 1080, 1.0), mon(1280, 720, 1.0)];
        let it = |kind, m, col, row| DeskItem { kind, mon: m, col, row };
        let wants = [
            it(DeskKind::Clock, 0, 0, 0),
            it(DeskKind::Calendar, 0, 0, 0), // taken: the next free cell
            it(DeskKind::Month, 3, 1, 1),    // no such monitor: the primary
            it(DeskKind::Batteries, 1, 40, 40), // past the grid: its last cell
        ];
        let cells = resolve(&wants, &mons);
        assert_eq!(cells[0], (0, 0, 0));
        assert_eq!(cells[1], (0, 0, 1));
        assert_eq!(cells[2], (0, 1, 1));
        let (cols, rows) = grid(&mons[1]);
        assert_eq!(cells[3], (1, cols - 1, rows - 1));
        // A new widget goes under the last one of the first column.
        assert_eq!(free_cell(&wants[..2], &mons), (0, 2));
        assert_eq!(free_cell(&[], &mons), (0, 0));
    }

    #[test]
    fn a_widget_is_redrawn_only_for_its_own_content() {
        let mut d = Data { now: Now { year: 2026, month: 12, day: 12, weekday: 6, hour: 10, minute: 9 }, ..Default::default() };
        let all = |d: &Data| DeskKind::ALL.map(|k| sig(k, d, 7));
        let a = all(&d);
        d.now.minute = 10;
        let b = all(&d);
        // A minute later: the clock alone.
        assert!(a[0] != b[0] && a[1..] == b[1..]);
        d.battery = Some((80, Power::Battery));
        let c = all(&d);
        assert!(b[..3] == c[..3] && b[3] != c[3]);
        d.now.day = 13;
        let e = all(&d);
        assert!(c[0] == e[0] && c[1] != e[1] && c[2] != e[2] && c[3] == e[3]);
        // Another look (theme, tone, scale): everything.
        assert!(DeskKind::ALL.iter().zip(e).all(|(k, s)| sig(*k, &d, 8) != s));
    }
}
