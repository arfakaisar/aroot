//! Desktop widgets (vault: HIG Widgets): Clock, Calendar, Month, Batteries, Now Playing, Weather,
//! Reminders, any number of each. They lie on the desktop under every window, like macOS desktop
//! widgets: full colour while the desktop is in front, one colour and dimmed while an app is.
//!
//! Each widget is the usual pair: a glass host (Liquid Glass, live refraction of the wallpaper
//! behind it: see `GlassHost::new_under`; DWM's glass where Liquid Glass doesn't run) and a
//! layered content window, neither
//! topmost nor activatable, kept at the bottom of the window order (above the desktop itself,
//! which Windows keeps last).
//!
//! Safety (vault: Game and Anti-cheat Safety): nothing here polls. A widget is drawn when its
//! own content changed, on events the app already has: the clock's minute tick, the power
//! notifications, a foreground change, a media session or Bluetooth device event (subscribed only
//! while a widget that shows it is on screen: `sources`). Covered by the front window, it is not drawn at all
//! until that changes. A timer runs for the frames of a fade or of a dropped widget sliding into
//! its cell, and one waits for the next weather while a Weather widget with a city can be seen
//! (`system::weather`); a note's tasks come from its folder's change notification
//! (`features::tasks`). The wallpaper's colour (Tinted, dimmed) is decoded once per wallpaper
//! change on a short-lived thread (`tint`). Hidden in game mode with everything else. Nothing is
//! done to Explorer: the widgets are our own top-level windows, never children of the desktop.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};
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

use crate::config::{DeskItem, DeskKind, DeskOpt, DeskSize, TempUnit, WidgetDim, WidgetStyle};
use crate::features::{tasks, CalEvent};
use crate::system::btbattery::{self, BtBattery};
use crate::system::controls::{self, MediaCmd, MediaInfo};
use crate::system::{shell, sysinfo, weather};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::bar::Power;
use crate::ui::gfx::*;
use crate::util::log;

mod draw; // what each widget shows
mod edit; // Edit Widget…: a widget's own options
mod gallery; // the previews in Settings > Widgets
mod grid; // cells, places, who gives way to whom
mod look; // plate, colours and glass per style and tone
mod reminders; // the Reminders widget
mod sky; // the Weather widget and its symbols
mod tint; // the wallpaper's colour under a widget
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--desk-render)

use draw::Fonts;
pub use edit::{choose_note, open_editor, take_edits, Edit, OPEN_METEO};
pub use gallery::Preview;
use grid::*;
pub use grid::{free_place, resize, Mon};
#[cfg_attr(not(aroot_dev), allow(unused_imports))] // the off-screen desktop render
pub use grid::layout;
#[cfg(aroot_dev)]
pub use shots::{draw_layout, render_liquid, render_png};

/// Posted to the app's control window: wParam = `DESK_*`, lParam = the widget (`widget_code`).
pub const WM_APP_DESK: u32 = WM_APP + 80;
/// A widget was dropped in another cell: save `cells()`.
pub const DESK_MOVED: usize = 1;
/// Right click: the widget's menu.
pub const DESK_MENU: usize = 2;
/// Click: open what the widget stands for.
pub const DESK_OPEN: usize = 3;
/// The Bluetooth batteries changed (`btbattery::latest`; no widget in lParam).
pub const DESK_BT: usize = 4;
/// There is new weather, or the next one is due (no widget in lParam).
pub const DESK_WEATHER: usize = 5;
/// A watched note was read (lParam 1: a task could not be ticked).
pub const DESK_TASKS: usize = 6;
/// Somebody chose an option of a widget: `take_edits`.
pub const DESK_EDITED: usize = 7;

const CLASS: PCWSTR = w!("arootDesk");
/// Continuous corner of a widget under Liquid Glass.
const RADIUS: f32 = crate::ui::radii::WIDGET;
/// Room around the body for the glass shadow.
const MARGIN: f32 = 30.0;
const TIMER_ANIM: usize = 1;
const FRAME_MS: u32 = 15;
/// Full colour <-> dimmed (macOS 27 switches within a few frames; a short fade reads calmer).
const TONE_MS: f32 = 150.0;
/// A dropped widget settling into its cell (ease-out, no overshoot).
const SLIDE_MS: f32 = 200.0;
/// A dragged widget's glass goes see-through (its plate as much: `look::DRAG_PLATE`).
const DRAG_OPACITY: f32 = 0.75;
/// The target cell's outline while dragging: white stroke, and a faint dark one outside it so it
/// shows on light wallpapers too (DIP, alpha).
const OUTLINE_W: f32 = 1.5;
const OUTLINE_A: f32 = 0.6;
const OUTLINE_DARK_A: f32 = 0.22;
/// Room around the outline in its window.
const OUTLINE_PAD: f32 = 4.0;
/// The wallpaper's colour before it is known.
const WALL_UNKNOWN: tint::Rgb = [0.45, 0.47, 0.50];

/// What the app hands over: the widgets to show (none = widgets off) and where they may be.
pub struct Spec<'a> {
    pub items: &'a [DeskItem],
    pub style: WidgetStyle,
    pub dim: WidgetDim,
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

impl Now {
    fn from(t: &SYSTEMTIME) -> Now {
        Now { year: t.wYear as i64, month: t.wMonth as u32, day: t.wDay as u32, weekday: t.wDayOfWeek as u32, hour: t.wHour as u32, minute: t.wMinute as u32 }
    }
}

/// Everything the widgets show.
#[derive(Clone, Default)]
struct Data {
    now: Now,
    /// The same moment in UTC (other cities' time, the weather's hours).
    utc: SYSTEMTIME,
    /// Upcoming dates (the Calendar panel's list), and the heading of the note each is under.
    events: Vec<CalEvent>,
    under: Vec<String>,
    /// This PC's battery (percent, power state); None = no battery.
    battery: Option<(u8, Power)>,
    /// Connected Bluetooth devices that report their level.
    bt: Vec<BtBattery>,
    /// The current media session; None = nothing is playing.
    media: Option<MediaInfo>,
    /// The weather of each Weather widget's city.
    weather: Vec<(weather::At, weather::Shown)>,
    /// The region measures in °F; shows the hours as 0 to 23.
    us_units: bool,
    h24: bool,
    /// Each Reminders widget's note, and what was ticked here but isn't in a reading yet.
    tasks: Vec<(String, Arc<tasks::List>)>,
    ticked: Vec<(String, tasks::Task)>,
}

impl Data {
    /// The time, and how this region writes it.
    fn read_clock(&mut self) {
        self.now = now();
        self.utc = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
        (self.us_units, self.h24) = (weather::system_fahrenheit(), weather::system_24h());
    }

    fn set_events(&mut self, events: Vec<CalEvent>) {
        self.under = events.iter().map(|e| crate::features::today::heading_of(e).unwrap_or_default()).collect();
        self.events = events;
    }

    /// `utc` as seconds since 1970.
    fn unix(&self) -> i64 {
        let t = &self.utc;
        crate::features::today::days_from_civil(t.wYear as i64, t.wMonth as u32, t.wDay as u32) * 86400 + t.wHour as i64 * 3600 + t.wMinute as i64 * 60 + t.wSecond as i64
    }
}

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
    /// Its place in config.ini's list.
    n: usize,
    kind: DeskKind,
    /// The size it has (config.ini's, `want`, or the largest there is room for: `resolve`).
    size: DeskSize,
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
    /// A transport button or a task's circle held down (its index), and whether the pointer is
    /// still on it.
    button: Option<(usize, bool)>,
    /// The task of that circle.
    task: Option<tasks::Task>,
    /// Sliding to its cell: since when, from where.
    slide: Option<(Instant, (i32, i32))>,
    /// The wallpaper's colour under its cell.
    wall: tint::Rgb,
    /// The glass its window shows (None = not set yet).
    glass: Option<look::Glass>,
}

/// The empty rounded outline that marks where a dragged widget will land.
struct Outline {
    hwnd: HWND,
    surf: Surface,
    /// The cell and scale it shows; None = hidden.
    at: Option<(Cell, u32)>,
}

struct Desk {
    gfx: Gfx,
    pal: Palette,
    /// The dark palette (Dark style in Light mode).
    dark_pal: Palette,
    style: WidgetStyle,
    dim: WidgetDim,
    mons: Vec<Mon>,
    /// Each monitor's whole rect (the wallpaper covers it).
    full: Vec<RECT>,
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
    /// The wallpaper, small (None until the first decode is in), and the key last asked for.
    wall: Option<tint::Wall>,
    wall_key: String,
    outline: Option<Outline>,
}

/// The dark palette next to `pal` (the Dark style's colours in Light mode).
fn dark_of(pal: &Palette) -> Palette {
    if pal.dark || pal.hc {
        return *pal;
    }
    let mut d = Palette::new(true, 0.25, crate::config::Accent::Auto);
    d.accent = pal.accent;
    d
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

// ---------------------------------------------------------------- data

fn now() -> Now {
    Now::from(&unsafe { windows::Win32::System::SystemInformation::GetLocalTime() })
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

/// The desktop is the front window (None: nothing, or a surface of ours such as a menu, the
/// Dock or a widget (`ours`), which says nothing). Aroot's own desktop (shell mode) counts as the
/// desktop; Aroot's ordinary windows (Settings, a Properties sheet) count as an app.
fn desktop_front(ours: impl Fn(HWND) -> bool) -> Option<bool> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        if is_desktop(fg) {
            return Some(true);
        }
        if sysinfo::window_pid(fg) == GetCurrentProcessId() && (ours(fg) || crate::ui::desktop::owns(fg) || GetWindowLongW(fg, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0) {
            return None;
        }
        Some(false)
    }
}

fn is_desktop(h: HWND) -> bool {
    sysinfo::is_desktop_class(&sysinfo::class_name(h))
}

/// What a widget's picture depends on: it is drawn again only when this changes.
fn sig(kind: DeskKind, opt: &DeskOpt, data: &Data, look: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    look.hash(&mut h);
    let n = &data.now;
    match kind {
        DeskKind::Clock => match draw::elsewhere(opt, data) {
            Some((n, diff, day)) => (n.hour % 12, n.minute, diff, day, &opt.city).hash(&mut h),
            None => (n.hour % 12, n.minute).hash(&mut h),
        },
        DeskKind::Calendar => {
            (n.year, n.month, n.day).hash(&mut h);
            for e in draw::dates(opt, data).take(draw::LIST_MAX) {
                (&e.what, &e.label, e.days, e.approx).hash(&mut h);
            }
            for e in draw::dates(opt, data) {
                // (How many there are, and the extra large one's dots.)
                e.day.hash(&mut h);
            }
        }
        DeskKind::Month => {
            (n.year, n.month, n.day).hash(&mut h);
            for e in draw::dates(opt, data).filter(|e| !e.approx) {
                e.day.hash(&mut h);
            }
        }
        DeskKind::Batteries => {
            data.battery.map(|(p, w)| (p, w as u8)).hash(&mut h);
            for b in &data.bt {
                (&b.name, b.kind as u8, b.level).hash(&mut h);
            }
        }
        DeskKind::NowPlaying => {
            if let Some(m) = &data.media {
                (&m.title, &m.artist, &m.app, m.playing, m.art.as_ref().map(|a| std::sync::Arc::as_ptr(&a.px) as usize)).hash(&mut h);
            }
        }
        DeskKind::Weather => {
            (opt.at, &opt.city, sky::fahrenheit(opt, data), data.h24).hash(&mut h);
            if let Some(w) = sky::of(opt, data) {
                let old = (w.age > sky::OLD_MIN).then(|| sky::ago(w.age));
                (w.failed, w.forecast.as_ref().map(|f| Arc::as_ptr(f) as usize), old).hash(&mut h);
                if let Some(f) = &w.forecast {
                    // The hours left to show, and the day there.
                    let t = data.unix();
                    (f.hours.iter().filter(|h| h.time > t).count(), (t + f.offset).div_euclid(86400)).hash(&mut h);
                }
            }
        }
        DeskKind::Reminders => {
            opt.file.hash(&mut h);
            if let Some(l) = reminders::of(opt, data) {
                // (Not `note`: another text of the note with the same tasks looks the same.)
                (l.state, &l.open, l.done).hash(&mut h);
                l.open.iter().filter(|t| reminders::ticked(opt, data, t)).for_each(|t| t.hash(&mut h));
            }
        }
    }
    h.finish()
}

pub fn kind_index(k: DeskKind) -> isize {
    DeskKind::ALL.iter().position(|x| *x == k).unwrap_or(0) as isize
}

/// Widget `n` of config.ini's list, its kind and a size, as a message or a menu item carries it.
pub fn widget_code(n: usize, kind: DeskKind, size: DeskSize) -> isize {
    (n as isize) << 8 | kind_index(kind) << 4 | size as isize
}

/// What `widget_code` made (`None` = no widget).
pub fn widget_at(code: isize) -> Option<(usize, DeskKind, DeskSize)> {
    let kind = *DeskKind::ALL.get(usize::try_from(code >> 4 & 15).ok()?)?;
    let size = *DeskSize::ALL.get(usize::try_from(code & 15).ok()?)?;
    Some((usize::try_from(code >> 8).ok()?, kind, size))
}

// ---------------------------------------------------------------- windows

unsafe fn create(gfx: &Gfx, pal: &Palette, bd: Option<&Backdrop>, want: DeskItem, n: usize) -> Result<Widget> {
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
    let host = GlassHost::new_under(bd, bg, pal.dark);
    Ok(Widget { n, kind: want.kind, size: want.size, want, at: (0, 0, 0), host, fg, surf, fonts, s: 1.0, x: 0, y: 0, sig: None, drag: None, button: None, task: None, slide: None, wall: WALL_UNKNOWN, glass: None })
}

/// The outline's window: layered, click-through, never activated, not topmost.
unsafe fn create_outline(gfx: &Gfx) -> Result<Outline> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let hwnd = CreateWindowExW(ex, CLASS, w!("aroot widget outline"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    match Surface::new(gfx, 1, 1) {
        Ok(surf) => {
            shell::exclude_from_peek(hwnd);
            Ok(Outline { hwnd, surf, at: None })
        }
        Err(e) => {
            let _ = DestroyWindow(hwnd);
            Err(e)
        }
    }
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
        let (w, h) = extent(self.s, self.span());
        RECT { left: self.x, top: self.y, right: self.x + w, bottom: self.y + h }
    }

    fn span(&self) -> Span {
        self.size.span()
    }

    fn code(&self) -> isize {
        widget_code(self.n, self.kind, self.size)
    }

    fn spot(&self) -> Spot {
        (self.at, self.span())
    }

    /// Being dragged (past the click slop).
    fn dragged(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.moved)
    }
}

/// Draw the empty rounded outline of a widget's body `body` (in `rt`).
unsafe fn draw_outline(g: &Gfx, rt: &ID2D1RenderTarget, body: D2D_RECT_F, s: f32) {
    let Ok(brush) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, OUTLINE_DARK_A), None) else { return };
    let grow = |d: f32| rf(body.left - d, body.top - d, body.right + d, body.bottom + d);
    // The dark stroke just outside, the white one just inside the widget's edge.
    let dark_w = 1.0 * s;
    if let Some(sh) = g.glass_shape(grow(dark_w / 2.0), RADIUS * s + dark_w / 2.0) {
        rt.DrawGeometry(&sh, &brush, dark_w, None);
    }
    let w = OUTLINE_W * s;
    if let Some(sh) = g.glass_shape(grow(-w / 2.0), RADIUS * s - w / 2.0) {
        brush.SetColor(&col(1.0, 1.0, 1.0, OUTLINE_A));
        rt.DrawGeometry(&sh, &brush, w, None);
    }
}

impl Desk {
    fn new(pal: &Palette) -> Result<Desk> {
        let front = desktop_front(|_| false).unwrap_or(true);
        Ok(Desk {
            gfx: crate::ui::dialog::shared_gfx()?,
            pal: *pal,
            dark_pal: dark_of(pal),
            style: WidgetStyle::Default,
            dim: WidgetDim::Auto,
            mons: Vec::new(),
            full: Vec::new(),
            items: Vec::new(),
            data: Data::default(),
            visible: false,
            front,
            tone: if front { 0.0 } else { 1.0 },
            fade: None,
            raised: false,
            timer: None,
            wall: None,
            wall_key: String::new(),
            outline: None,
        })
    }

    /// The tone the widgets go to: 1 = dimmed.
    fn tone_to(&self) -> f32 {
        let dim = match self.dim {
            WidgetDim::Auto => !self.front,
            WidgetDim::Always => true,
            WidgetDim::Never => false,
        };
        if dim {
            1.0
        } else {
            0.0
        }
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
        place(&self.mons[m], col, row, self.items[i].span())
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
        let ((wd, ht), m) = (extent(w.s, w.span()), (MARGIN * w.s).ceil() as i32);
        w.host.place(x, y, wd, ht, RADIUS * w.s, false);
        unsafe {
            let _ = SetWindowPos(w.fg, None, x - m, y - m, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// The front window's rect while an app is in front: a widget wholly under it skips the
    /// frames of a fade (nobody sees them); the fade's last frame draws every widget.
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
        let glass = self.glass_now();
        let Desk { gfx, pal, dark_pal, style, data, items, tone, .. } = self;
        let w = &mut items[i];
        let drag = w.dragged();
        // The wallpaper's colour: every look over clear glass takes it (the plate keeps the
        // content legible over it); an opaque surface (transparency off, contrast) doesn't.
        let wall = if pal.opaque.is_none() && !pal.hc { w.wall } else { WALL_UNKNOWN };
        let look = pal.look_key() ^ ((tone.to_bits() as u64) << 32) ^ w.s.to_bits() as u64 ^ look::key(*style, wall, glass, drag).rotate_left(13) ^ (w.size as u64) << 61 ^ draw::held(w.button).rotate_left(47);
        let key = sig(w.kind, &w.want.opt, data, look);
        if w.sig == Some(key) {
            return;
        }
        let b = w.body();
        if w.sig.is_some() && cover.is_some_and(|c| c.left <= b.left && c.top <= b.top && c.right >= b.right && c.bottom >= b.bottom) {
            return;
        }
        let (s, (wd, ht)) = (w.s, extent(w.s, w.span()));
        let (wd, ht) = (wd as f32, ht as f32);
        let m = (MARGIN * s).ceil();
        if w.surf.resize((wd + 2.0 * m) as i32, (ht + 2.0 * m) as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*w.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let body = rf(m, m, m + wd, m + ht);
            let lk = look::look(pal, dark_pal, *style, *tone, wall, glass, drag);
            // The chrome (rim, contour, shadow) of the glass the window shows.
            let gp = if glass.dark && !pal.dark { &*dark_pal } else { &*pal };
            let (kind, tint) = if glass.clear { (Glass::Clear, gp.glass) } else { (Glass::Regular, gp.menu_glass) };
            // The face is the glass window behind: the plate goes under the rim (it never
            // covers the glass's edge). An opaque surface is drawn here: the plate over it.
            let under = pal.opaque.is_none() && backdrop::dwm_face();
            if under {
                draw::plate(gfx, &rt, &lk, s, body);
            }
            draw_glass_as(kind, gfx, &rt, body, RADIUS * s, s, gp, tint, true);
            if glass.clear {
                // The clear material's specular edge, the Dock's own.
                crate::ui::gfx::clear_rim(gfx, &rt, body, RADIUS * s, s, gp);
            }
            if !under {
                draw::plate(gfx, &rt, &lk, s, body);
            }
            draw::widget(gfx, &rt, &w.fonts, pal, s, w.kind, w.size, &w.want.opt, data, w.button, &lk, body);
            let _ = rt.EndDraw(None, None);
        }
        w.surf.present(w.fg, w.x - m as i32, w.y - m as i32, 255);
        w.sig = Some(key);
    }

    /// Draw what changed. Only a fade's frames leave out covered widgets: a window that later
    /// uncovers one without the front window changing (restored from maximized, snapped by
    /// keyboard) would otherwise show a picture that is minutes old.
    fn refresh(&mut self) {
        if !self.visible {
            return;
        }
        // A widget the front window no longer covers: its Liquid Glass captures and renders
        // again (it keeps none while covered; cheap when nothing changed).
        for w in &self.items {
            w.host.shown();
        }
        let cover = if self.fade.is_some() { self.cover() } else { None };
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
            let to = self.tone_to();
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
        let to = self.tone_to();
        if self.fade.is_none() && self.tone == to {
            return;
        }
        if !self.visible || crate::ui::appearance::reduce_motion() {
            self.tone = to;
            self.fade = None;
        } else {
            self.fade = Some((self.tone, Instant::now()));
            self.animate();
        }
    }

    /// The glass the widgets' windows show: the style's, the same full colour, dimmed and
    /// through the fade (only the plate and the content change: it stays Liquid Glass).
    fn glass_now(&self) -> look::Glass {
        look::glass(&self.pal, self.style)
    }

    /// Give every widget's window the glass `glass_now` asks for (only where it changed).
    fn sync_glass(&mut self) {
        let g = self.glass_now();
        for w in self.items.iter_mut() {
            if w.glass != Some(g) {
                w.host.set_look(g.look());
                w.host.set_dark(g.dark);
                w.glass = Some(g);
                w.sig = None;
            }
        }
    }

    /// The wallpaper's colour under widget `i`'s cell.
    fn retint(&mut self, i: usize) {
        let (m, _, _) = self.items[i].at;
        let (x, y) = self.target(i);
        let (wd, ht) = extent(self.mons[m].s, self.items[i].span());
        let full = self.full.get(m).copied().unwrap_or(self.mons[m].area);
        let r = RECT { left: x, top: y, right: x + wd, bottom: y + ht };
        self.items[i].wall = self.wall.as_ref().map(|wl| wl.under(full, r)).unwrap_or(WALL_UNKNOWN);
    }

    /// A finished wallpaper decode: every widget takes its colour (and is drawn if it changed).
    fn take_wall(&mut self) {
        let Some((key, wall)) = tint::take() else { return };
        if key != self.wall_key {
            return;
        }
        self.wall = Some(wall);
        for i in 0..self.items.len() {
            self.retint(i);
        }
        self.refresh();
    }

    /// Decode the wallpaper if it is not the one decoded last (never while hidden).
    fn want_wall(&mut self) {
        self.take_wall();
        let Some(w) = self.items.first() else { return };
        if !self.visible {
            return;
        }
        let req = tint::Request::current();
        if req.key != self.wall_key {
            self.wall_key = req.key.clone();
            tint::spawn(req, w.fg);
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
                // Companion mode: Aroot's desktop right under them, over Explorer's raised one
                // (the first widget is the lowest: each went right under `after`).
                if let Some(w) = self.items.first() {
                    crate::ui::desktop::raise(w.host.hwnd);
                }
            } else {
                for w in &self.items {
                    if self.raised {
                        let _ = SetWindowPos(w.host.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                    }
                    // The content window is owned by the glass: it stays right above it.
                    let _ = SetWindowPos(w.host.hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
                }
                // Shell mode: Aroot's desktop goes back under them.
                crate::ui::desktop::sink();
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
            self.data.read_clock();
            self.data.battery = read_battery();
            self.read_feeds();
            if let Some(f) = desktop_front(|h| self.owns(h)) {
                self.front = f;
            }
            self.tone = self.tone_to();
            self.fade = None;
            self.sync_glass();
            for i in 0..self.items.len() {
                // Whatever was missed while hidden: drawn before it shows, covered or not.
                self.items[i].sig = None;
                self.draw(i, None);
            }
            // New windows go under the others; a relayout during Show Desktop leaves them up.
            self.layer(self.raised);
            self.want_wall();
            for w in &self.items {
                unsafe {
                    let _ = ShowWindow(w.host.hwnd, SW_SHOWNOACTIVATE);
                    let _ = ShowWindow(w.fg, SW_SHOWNOACTIVATE);
                }
                // Liquid Glass captures again (none was kept while they were hidden).
                w.host.shown();
            }
        } else {
            // Nothing keeps running while hidden: the fade and the slides end where they lead.
            self.stop_timer();
            self.fade = None;
            self.tone = self.tone_to();
            for i in 0..self.items.len() {
                let w = &mut self.items[i];
                let dragged = w.dragged();
                let moving = w.slide.take().is_some() | w.drag.take().is_some();
                (w.button, w.task) = (None, None);
                if dragged {
                    w.host.set_opacity(1.0);
                    w.sig = None;
                }
                if moving {
                    let (x, y) = self.target(i);
                    self.move_to(i, x, y);
                }
            }
            self.hide_outline();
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
        self.dark_pal = dark_of(spec.pal);
        self.style = spec.style;
        self.mons = spec.mons;
        self.full = self.mons.iter().map(|m| tint::monitor_rect(m.area)).collect();
        self.dim = spec.dim;
        self.data.set_events(spec.events);
        self.data.read_clock();
        self.data.battery = read_battery();
        // Each listed widget keeps its window: the one that is exactly it, else (a new size, cell
        // or option) one of its kind that is left. Windows nobody wants are closed.
        let mut old = std::mem::take(&mut self.items);
        let mut taken: Vec<Option<Widget>> = spec.items.iter().map(|it| old.iter().position(|w| w.want == *it).map(|k| old.remove(k))).collect();
        for (slot, it) in taken.iter_mut().zip(spec.items).filter(|(slot, _)| slot.is_none()) {
            *slot = old.iter().position(|w| w.kind == it.kind).map(|k| old.remove(k));
        }
        for w in old {
            if self.timer == Some(w.fg) {
                self.stop_timer();
            }
            w.destroy();
        }
        // config.ini's order (the first of two widgets wanting one cell keeps it).
        for (n, (slot, it)) in taken.into_iter().zip(spec.items).enumerate() {
            match slot {
                Some(mut w) => {
                    (w.n, w.want) = (n, it.clone());
                    self.items.push(w);
                }
                None => match unsafe { create(&self.gfx, &self.pal, spec.bd, it.clone(), n) } {
                    Ok(w) => self.items.push(w),
                    Err(e) => log(&format!("widget {}: cannot create the window: {e}", it.kind.key())),
                },
            }
        }
        let wants: Vec<DeskItem> = self.items.iter().map(|w| w.want.clone()).collect();
        for (i, (at, size)) in resolve(&wants, &self.mons).into_iter().enumerate() {
            let w = &mut self.items[i];
            (w.at, w.size) = (at, size);
            (w.button, w.task) = (None, None);
            if w.dragged() {
                w.host.set_opacity(1.0);
            }
            w.slide = None;
            w.drag = None;
            // The look may be new (Reload, a setting, the style): drawn again.
            w.sig = None;
            w.glass = None;
            self.fit(i);
            self.retint(i);
            let (x, y) = self.target(i);
            self.move_to(i, x, y);
        }
        self.hide_outline();
        self.sync_glass();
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
        // A transport button: no drag starts on it, it acts when let go over it.
        if w.kind == DeskKind::NowPlaying && w.slide.is_none() {
            if let Some(k) = draw::button_at(w.size, (p.x - w.x) as f32 / w.s, (p.y - w.y) as f32 / w.s).filter(|_| self.data.media.is_some()) {
                w.button = Some((k, true));
                self.draw(i, None);
                return true;
            }
        }
        // A task's circle: the same.
        if w.kind == DeskKind::Reminders && w.slide.is_none() {
            if let Some(l) = reminders::of(&w.want.opt, &self.data) {
                if let Some(k) = reminders::circle_at(w.size, l.open.len(), (p.x - w.x) as f32 / w.s, (p.y - w.y) as f32 / w.s) {
                    let t = &l.open[k];
                    if !reminders::ticked(&w.want.opt, &self.data, t) {
                        (w.button, w.task) = (Some((k, true)), Some(t.clone()));
                        self.draw(i, None);
                    }
                    return true;
                }
            }
        }
        // Caught while sliding: it goes on from where it is.
        w.slide = None;
        w.drag = Some(Drag { px: p.x, py: p.y, ox: w.x, oy: w.y, moved: false });
        true
    }

    fn drag_to(&mut self, fg: HWND, p: POINT) {
        let Some(i) = self.find(fg) else { return };
        let w = &mut self.items[i];
        if let Some((k, on)) = w.button {
            let (x, y) = ((p.x - w.x) as f32 / w.s, (p.y - w.y) as f32 / w.s);
            let under = match &w.task {
                // (The list may change meanwhile: its length doesn't matter here.)
                Some(_) => reminders::circle_at(w.size, k + 1, x, y),
                None => draw::button_at(w.size, x, y),
            };
            let now = under == Some(k);
            if now != on {
                w.button = Some((k, now));
                self.draw(i, None);
            }
            return;
        }
        let Some(d) = &mut w.drag else { return };
        let (dx, dy) = (p.x - d.px, p.y - d.py);
        let mut start = false;
        if !d.moved && dx.abs().max(dy.abs()) as f32 > 4.0 * w.s {
            d.moved = true;
            start = true;
        }
        if !d.moved {
            return;
        }
        let (x, y) = (d.ox + dx, d.oy + dy);
        self.move_to(i, x, y);
        if start {
            self.lift(i);
        }
        // The outline goes to the cell it would land in (drawn again only when that changes).
        let cell = self.cell_under(i);
        self.show_outline(i, cell);
    }

    /// A drag began: the widget turns see-through and goes above the other widgets.
    fn lift(&mut self, i: usize) {
        // Its glass (live, the wallpaper under its rim bends while it moves) goes see-through.
        self.items[i].host.set_opacity(DRAG_OPACITY);
        self.draw(i, None);
        if !self.raised {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            for (j, w) in self.items.iter().enumerate() {
                if j != i {
                    unsafe {
                        let _ = SetWindowPos(w.host.hwnd, Some(HWND_BOTTOM), 0, 0, 0, 0, flags);
                    }
                }
            }
            crate::ui::desktop::sink();
        }
    }

    /// The place widget `i` would land in: the nearest one of the monitor under its middle
    /// (for a medium or large widget, the cell nearest to its top right one).
    fn cell_under(&self, i: usize) -> Cell {
        let w = &self.items[i];
        let b = w.body();
        let (cx, cy) = ((b.left + b.right) / 2, (b.top + b.bottom) / 2);
        let dist = |m: &Mon| {
            let dx = (m.area.left - cx).max(cx - m.area.right).max(0) as i64;
            let dy = (m.area.top - cy).max(cy - m.area.bottom).max(0) as i64;
            dx * dx + dy * dy
        };
        let m = (0..self.mons.len()).min_by_key(|&k| dist(&self.mons[k])).unwrap_or(0);
        let half = unit(self.mons[m].s).0 / 2;
        let (col, row) = nearest(&self.mons[m], b.right - half, b.top + half);
        let (col, row) = clamp_to(&self.mons[m], col, row, self.size_on(i, m).span());
        (m, col, row)
    }

    /// The size widget `i` has on monitor `m`: on its own the one it shows (smaller than config.ini's
    /// where there was no room).
    fn size_on(&self, i: usize, m: usize) -> DeskSize {
        let w = &self.items[i];
        if m == w.at.0 {
            return w.size;
        }
        largest_fit(w.kind, w.want.size, &self.mons[m])
    }

    /// The outline at `cell`, right under the dragged widget `i` (made the first time).
    fn show_outline(&mut self, i: usize, cell: Cell) {
        let mon = self.mons[cell.0];
        let size = self.size_on(i, cell.0);
        let key = (cell, mon.s.to_bits() ^ (size as u32) << 30);
        if self.outline.as_ref().is_some_and(|o| o.at == Some(key)) {
            return;
        }
        if self.outline.is_none() {
            match unsafe { create_outline(&self.gfx) } {
                Ok(o) => self.outline = Some(o),
                Err(e) => {
                    log(&format!("widgets: cannot create the outline: {e}"));
                    return;
                }
            }
        }
        let (below, span) = (self.items[i].host.hwnd, size.span());
        let Desk { gfx, outline, .. } = self;
        let Some(o) = outline.as_mut() else { return };
        let (s, (wd, ht)) = (mon.s, extent(mon.s, span));
        let pad = (OUTLINE_PAD * s).ceil() as i32;
        if o.surf.resize(wd + 2 * pad, ht + 2 * pad).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*o.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw_outline(gfx, &rt, rf(pad as f32, pad as f32, (pad + wd) as f32, (pad + ht) as f32), s);
            let _ = rt.EndDraw(None, None);
        }
        let (x, y) = place(&mon, cell.1, cell.2, span);
        o.surf.present(o.hwnd, x - pad, y - pad, 255);
        unsafe {
            let _ = SetWindowPos(o.hwnd, Some(below), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        o.at = Some(key);
    }

    fn hide_outline(&mut self) {
        if let Some(o) = self.outline.as_mut() {
            if o.at.take().is_some() {
                unsafe {
                    let _ = ShowWindow(o.hwnd, SW_HIDE);
                }
            }
        }
    }

    /// The button came up (or the capture went away, `lost`): a drag drops the widget in the
    /// nearest cell, anything else was a click.
    fn release(&mut self, fg: HWND, lost: bool) -> Option<usize> {
        let i = self.find(fg)?;
        if let Some((k, on)) = self.items[i].button.take() {
            let task = self.items[i].task.take();
            if on && !lost {
                match task {
                    Some(t) => self.tick_task(i, t),
                    None => self.transport(k),
                }
            }
            self.draw(i, None);
            return None;
        }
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

    /// A transport button of the Now Playing widget: sent to the media session on a worker (the
    /// front app keeps the focus). Play / pause shows at once; the session's own event follows
    /// and corrects it if the app did something else.
    fn transport(&mut self, k: usize) {
        let cmd = [MediaCmd::Prev, MediaCmd::PlayPause, MediaCmd::Next][k.min(2)];
        if cmd == MediaCmd::PlayPause {
            if let Some(m) = &mut self.data.media {
                m.playing = !m.playing;
            }
        }
        controls::media_cmd(cmd);
    }

    /// A task's circle in widget `i` was clicked: filled at once, the note is changed on a worker;
    /// its next reading takes the task off the list (or empties the circle again).
    fn tick_task(&mut self, i: usize, t: tasks::Task) {
        let file = self.items[i].want.opt.file.clone();
        let note = reminders::of(&self.items[i].want.opt, &self.data).filter(|l| l.open.contains(&t)).map(|l| l.note);
        if let Some(note) = note {
            tasks::tick(&file, &t, note, target(DESK_TASKS));
            self.data.ticked.push((file, t));
            // Another widget may show the same note.
            self.refresh();
        }
    }

    /// The cities of the Weather widgets: all, or only those not under the front window.
    fn places(&self, seen: bool) -> Vec<weather::At> {
        if !self.items.iter().any(|w| w.want.opt.at.is_some()) {
            return Vec::new();
        }
        let cover = if seen { self.cover() } else { None };
        let mut v: Vec<weather::At> = Vec::new();
        for w in self.items.iter().filter(|w| w.kind == DeskKind::Weather) {
            let b = w.body();
            let hidden = cover.is_some_and(|c| c.left <= b.left && c.top <= b.top && c.right >= b.right && c.bottom >= b.bottom);
            if let Some(at) = w.want.opt.at.filter(|at| !hidden && !v.contains(at)) {
                v.push(at);
            }
        }
        v
    }

    /// The notes of the Reminders widgets.
    fn notes(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for w in self.items.iter().filter(|w| w.kind == DeskKind::Reminders && !w.want.opt.file.is_empty()) {
            if !v.contains(&w.want.opt.file) {
                v.push(w.want.opt.file.clone());
            }
        }
        v
    }

    /// The weather and the tasks as last read (nothing is asked for here).
    fn read_feeds(&mut self) {
        self.data.weather = self.places(false).into_iter().map(|at| (at, weather::shown(at))).collect();
        self.data.tasks = self.notes().into_iter().map(|f| (f.clone(), tasks::latest(&f))).collect();
        let tasks = &self.data.tasks;
        self.data.ticked.retain(|(f, t)| tasks.iter().any(|(n, l)| n == f && l.open.contains(t)));
    }

    /// Widget `i` was let go: into the nearest place of the monitor it is over. Widgets already
    /// there give way (`rearrange`); with no room for them it goes back where it came from.
    fn drop_at(&mut self, i: usize) {
        // Solid again at once (macOS: within two frames), the outline goes.
        self.items[i].host.set_opacity(1.0);
        self.hide_outline();
        let new = self.cell_under(i);
        let size = self.size_on(i, new.0);
        let spots: Vec<Spot> = self.items.iter().map(|w| w.spot()).collect();
        let mut moved = vec![i];
        if let Some(cells) = rearrange(&spots, i, (new, size.span()), &self.mons) {
            self.items[i].size = size;
            for (j, at) in cells.into_iter().enumerate() {
                if at != self.items[j].at {
                    self.items[j].at = at;
                    if j != i {
                        moved.push(j);
                    }
                }
            }
        }
        let still = crate::ui::appearance::reduce_motion();
        for k in moved {
            let w = &mut self.items[k];
            (w.want.mon, w.want.col, w.want.row) = (w.at.0 as u8, w.at.1 as u16, w.at.2 as u16);
            let from = (w.x, w.y);
            // Another monitor may have another scale: redrawn at it, where it is (and in the
            // wallpaper's colour of its new cell).
            self.fit(k);
            self.retint(k);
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
    edit::check(spec.items, spec.visible);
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
    sources();
}

thread_local! {
    /// What the widgets on screen are subscribed to: media session, Bluetooth batteries.
    static SOURCES: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    /// The notes being watched for them, and whether any weather is waited for.
    static NOTES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static WEATHER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Where news for the widgets goes: the app's control window.
fn target(what: usize) -> (isize, u32, usize) {
    (crate::app::ctrl_hwnd().0 as isize, WM_APP_DESK, what)
}

/// Subscribe to what the widgets on screen show, and to nothing else: the media session only
/// while a Now Playing widget shows, the Bluetooth devices only while a Batteries one does
/// (hidden, removed, game mode: released).
fn sources() {
    let want = DESK.with(|c| {
        c.try_borrow().ok().map(|d| {
            let on = |k| d.as_ref().is_some_and(|d| d.visible && d.items.iter().any(|w| w.kind == k));
            (on(DeskKind::NowPlaying), on(DeskKind::Batteries))
        })
    });
    let Some(want) = want else { return };
    let was = SOURCES.replace(want);
    if want.0 != was.0 {
        controls::media_watch(controls::MediaUser::Widget, want.0);
        if !want.0 {
            with(|d| d.data.media = None);
        }
    }
    if want.1 != was.1 {
        btbattery::watch(target(DESK_BT), want.1);
        // (The menu bar's capsule may have the list already: then no message follows.)
        let bt = if want.1 { btbattery::latest() } else { Vec::new() };
        with(|d| {
            if d.data.bt != bt {
                d.data.bt = bt;
                if d.visible {
                    d.refresh();
                }
            }
        });
    }
    // The notes of the Reminders widgets on screen.
    let notes = with(|d| if d.visible { d.notes() } else { Vec::new() }).unwrap_or_default();
    if NOTES.with(|n| *n.borrow() != notes) {
        tasks::watch(&notes, target(DESK_TASKS));
        NOTES.with(|n| *n.borrow_mut() = notes);
    }
    weather::keep(&with(|d| d.places(false)).unwrap_or_default());
    weather_due();
}

/// Ask for the weather that is due in the cities of the widgets that can be seen (shown, not
/// wholly under the front window); without any, nothing waits for the next time.
fn weather_due() {
    let seen = with(|d| if d.visible { d.places(true) } else { Vec::new() }).unwrap_or_default();
    if WEATHER.replace(!seen.is_empty()) || !seen.is_empty() {
        weather::check(&seen, target(DESK_WEATHER));
    }
}

/// New weather, or the next one is due (`DESK_WEATHER`).
pub fn weather_news() {
    weather_due();
    with(|d| {
        if d.visible {
            d.read_feeds();
            d.refresh();
        }
    });
}

/// The network changed: weather that could not be loaded is asked for again, and a note on a
/// share may be back.
pub fn network() {
    retry_weather();
    tasks::wake();
}

/// A drive came (it was plugged in, unlocked or connected): a note may be on it.
pub fn drives() {
    tasks::wake();
}

/// Weather that could not be loaded is asked for again (now, or a minute after the last try).
pub fn retry_weather() {
    if weather::failing() {
        weather::retry();
        weather_due();
    }
}

/// The PC woke up: old weather, notes on a drive that was away.
pub fn resumed() {
    weather_due();
    tasks::wake();
}

/// A note was read (`DESK_TASKS`); `failed` = a task could not be ticked: its circle is empty
/// again.
pub fn tasks_news(failed: bool) {
    with(|d| {
        if failed {
            let failed = tasks::take_failed();
            d.data.ticked.retain(|t| !failed.contains(t));
        }
        if d.visible {
            d.read_feeds();
            d.refresh();
        }
    });
}

/// The weather of `at` could not be loaded, and there is none to show.
pub fn no_weather(at: weather::At) -> bool {
    let w = weather::shown(at);
    w.failed && w.forecast.is_none()
}

/// The widget with this `DeskItem::id` is on screen now at this rect (its options open next to it).
fn body_of(id: u32) -> Option<RECT> {
    with(|d| d.items.iter().find(|w| w.want.id() == id).map(|w| w.body())).flatten()
}

/// News from the media session (`None` = nothing is playing).
pub fn media(m: Option<MediaInfo>) {
    // Position and players come along while the Control Center shows them: the widget doesn't, so
    // it isn't drawn again for them.
    let m = m.map(|m| MediaInfo { timeline: None, sources: Vec::new(), ..m });
    with(|d| {
        if d.visible && d.data.media != m {
            d.data.media = m;
            d.refresh();
        }
    });
}

/// The Bluetooth batteries changed (`DESK_BT`).
pub fn bluetooth() {
    with(|d| {
        if d.visible {
            d.data.bt = btbattery::latest();
            d.refresh();
        }
    });
}

/// Close every widget (widgets off, quitting).
pub fn close() {
    edit::close_editor();
    let d = DESK.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take()));
    if let Some(mut d) = d {
        d.stop_timer();
        for w in d.items.drain(..) {
            w.destroy();
        }
        if let Some(o) = d.outline.take() {
            unsafe {
                let _ = DestroyWindow(o.hwnd);
            }
        }
    }
    sources();
}

/// One of the widgets' windows (the app treats them as its own, not as a front app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && (edit::owns(h) || DESK.with(|c| c.try_borrow().map(|d| d.as_ref().is_some_and(|d| d.owns(h))).unwrap_or(false)))
}

/// A widget of this kind is on the desktop.
pub fn has(kind: DeskKind) -> bool {
    DESK.with(|c| c.try_borrow().map(|d| d.as_ref().is_some_and(|d| d.items.iter().any(|w| w.kind == kind))).unwrap_or(false))
}

/// Game mode, `--ui-hide`: hidden with everything else (no timer, no drawing), then back.
pub fn show(on: bool) {
    if !on {
        edit::close_editor();
    }
    with(|d| d.show(on));
    sources();
}

/// The front window changed (the app's foreground event): full colour for the desktop,
/// dimmed for an app; and whatever the old front window covered is drawn if it is behind.
pub fn foreground() {
    let Some(desktop) = desktop_front(owns) else { return };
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
    weather_due();
}

/// The clock's minute tick: the time, the date, the upcoming dates.
pub fn minute(events: Option<Vec<CalEvent>>) {
    with(|d| {
        d.data.read_clock();
        if let Some(e) = events {
            d.data.set_events(e);
        }
        // (The weather's age.)
        d.read_feeds();
        d.refresh();
    });
    // Bluetooth levels have no change event: read on this tick, on a worker, and only with a
    // device connected.
    if SOURCES.get().1 {
        btbattery::refresh();
    }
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
    // Also after sleep: what is connected may report another level.
    if SOURCES.get().1 {
        btbattery::refresh();
    }
}

/// Something may have uncovered a widget that was not drawn meanwhile (a window was moved).
pub fn refresh() {
    with(|d| d.refresh());
    weather_due();
}

/// The wallpaper (or how it is fitted, or the desktop colour) may have changed: decoded again
/// if it did (the Tinted style and the dimmed look take its colour).
pub fn wallpaper() {
    with(|d| d.want_wall());
}

/// Theme, accent, transparency or contrast changed.
pub fn set_palette(pal: &Palette) {
    edit::set_palette(pal);
    with(|d| {
        d.pal = *pal;
        d.dark_pal = dark_of(pal);
        for w in d.items.iter_mut() {
            // The glass tint may have changed too: every window is given its glass again.
            w.glass = None;
            w.sig = None;
        }
        d.sync_glass();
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

/// Every widget's body on screen (the shell-mode desktop keeps its icons out of them).
pub fn rects() -> Vec<RECT> {
    with(|d| d.items.iter().map(|w| w.body()).collect()).unwrap_or_default()
}

/// Every widget with its cell (after a drag).
pub fn cells() -> Vec<DeskItem> {
    with(|d| d.items.iter().map(|w| w.want.clone()).collect()).unwrap_or_default()
}

/// `widget` = its `widget_code` (-1 = none).
fn post(what: usize, widget: isize) {
    unsafe {
        let _ = PostMessageW(Some(crate::app::ctrl_hwnd()), WM_APP_DESK, WPARAM(what), LPARAM(widget));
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
        tint::WM_APP_WALL => {
            with(|d| d.take_wall());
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
            let out = with(|d| (d.release(hwnd, false), d.find(hwnd).map(|i| d.items[i].code())));
            let _ = ReleaseCapture();
            if let Some((Some(what), code)) = out {
                post(what, code.unwrap_or(-1));
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // The mouse was taken away mid-drag (Alt+Tab, a system dialog): dropped there.
            if lp.0 != hwnd.0 as isize {
                if let Some(Some(what)) = with(|d| d.release(hwnd, true)) {
                    post(what, -1);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            if let Some(Some(code)) = with(|d| d.find(hwnd).filter(|&i| d.on_body(i, p)).map(|i| d.items[i].code())) {
                post(DESK_MENU, code);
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

    #[test]
    fn a_widget_is_redrawn_only_for_its_own_content() {
        use tasks::{List, State, Task};
        let [clock, calendar, month, batteries, playing, weather, reminders] = [0, 1, 2, 3, 4, 5, 6];
        let mut d = Data { now: Now { year: 2026, month: 12, day: 12, weekday: 6, hour: 10, minute: 9 }, ..Default::default() };
        let place = DeskOpt { at: Some((3732, -12203)), city: "Cupertino".into(), ..Default::default() };
        let note = DeskOpt { file: "a.md".into(), ..Default::default() };
        let opt = |k| match k {
            DeskKind::Weather => place.clone(),
            DeskKind::Reminders => note.clone(),
            _ => DeskOpt::default(),
        };
        let all = |d: &Data| DeskKind::ALL.map(|k| sig(k, &opt(k), d, 7));
        // What changed between two of them.
        let diff = |a: [u64; 7], b: [u64; 7]| (0..7).filter(|&i| a[i] != b[i]).collect::<Vec<_>>();
        let mut last = all(&d);
        let mut step = |d: &Data, want: &[usize]| {
            let now = all(d);
            assert_eq!(diff(last, now), want);
            last = now;
        };
        d.now.minute = 10;
        step(&d, &[clock]);
        d.battery = Some((80, Power::Battery));
        step(&d, &[batteries]);
        d.now.day = 13;
        step(&d, &[calendar, month]);
        // A headset's level: Batteries. The track, then pausing it: Now Playing.
        d.bt = vec![BtBattery { name: "Headset".into(), kind: crate::system::devices::BtKind::Headphones, level: 70 }];
        step(&d, &[batteries]);
        d.media = Some(MediaInfo { title: "Song".into(), playing: true, ..Default::default() });
        step(&d, &[playing]);
        d.media.as_mut().unwrap().playing = false;
        step(&d, &[playing]);
        // The weather could not be loaded; its age counts only when it is old.
        d.weather = vec![((3732, -12203), weather::Shown { failed: true, ..Default::default() })];
        step(&d, &[weather]);
        d.weather[0].1.age = 20;
        step(&d, &[]);
        d.weather[0].1.age = 130;
        step(&d, &[weather]);
        // Another city's weather is nothing to this one.
        d.weather.push(((0, 0), weather::Shown::default()));
        step(&d, &[]);
        // The note's tasks, one of them ticked; another note.
        let t = Task::sample("Buy milk", 0);
        d.tasks = vec![("a.md".into(), Arc::new(List { state: State::Ok, open: vec![t.clone()], ..Default::default() }))];
        step(&d, &[reminders]);
        d.ticked = vec![("a.md".into(), t)];
        step(&d, &[reminders]);
        d.tasks.push(("b.md".into(), Arc::default()));
        step(&d, &[]);
        // Another look (theme, tone, scale): everything.
        assert!(DeskKind::ALL.iter().zip(all(&d)).all(|(k, s)| sig(*k, &opt(*k), &d, 8) != s));
        // A clock in another city.
        let tokyo = DeskOpt { zone: "Tokyo Standard Time".into(), city: "Tokyo".into(), ..Default::default() };
        d.utc = SYSTEMTIME { wYear: 2026, wMonth: 12, wDay: 13, wHour: 1, wMinute: 10, ..Default::default() };
        assert_ne!(sig(DeskKind::Clock, &tokyo, &d, 7), sig(DeskKind::Clock, &DeskOpt::default(), &d, 7));
    }

    #[test]
    fn a_message_names_one_widget() {
        for n in [0, 1, 39] {
            for k in DeskKind::ALL {
                for z in DeskSize::ALL {
                    assert_eq!(widget_at(widget_code(n, k, z)), Some((n, k, z)));
                }
            }
        }
        assert_eq!((widget_at(-1), widget_at(0xF0), widget_at(0x0F)), (None, None, None));
    }
}
