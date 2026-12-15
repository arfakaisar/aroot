//! Desktop widgets, small size (vault: HIG Widgets): Clock, Calendar, Month, Batteries. They
//! lie on the desktop under every window, like macOS desktop widgets: full colour while the
//! desktop is in front, one colour and dimmed while an app is.
//!
//! Each widget is the usual pair: a glass host (Liquid Glass, live refraction of the wallpaper
//! behind it: see `GlassHost::new_under`; DWM's glass where Liquid Glass doesn't run) and a
//! layered content window, neither
//! topmost nor activatable, kept at the bottom of the window order (above the desktop itself,
//! which Windows keeps last).
//!
//! Safety (vault: Game and Anti-cheat Safety): nothing here polls. A widget is drawn when its
//! own content changed, on events the app already has: the clock's minute tick, the power
//! notifications, a foreground change. Covered by the front window, it is not drawn at all
//! until that changes. The only timer runs for the frames of a fade or of a dropped widget
//! sliding into its cell. The wallpaper's colour (Tinted, dimmed) is decoded once per wallpaper
//! change on a short-lived thread (`tint`). Hidden in game mode with everything else. Nothing is
//! done to Explorer: the widgets are our own top-level windows, never children of the desktop.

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

use crate::config::{DeskItem, DeskKind, DeskSize, WidgetStyle};
use crate::features::CalEvent;
use crate::system::{shell, sysinfo};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::bar::Power;
use crate::ui::gfx::*;
use crate::util::log;

mod draw; // what each widget shows
mod look; // plate, colours and glass per style and tone
mod tint; // the wallpaper's colour under a widget
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--desk-render)

use draw::Fonts;
#[cfg(aroot_dev)]
pub use shots::{draw_layout, render_liquid, render_png};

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
    pub style: WidgetStyle,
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

/// Top-left of a widget `span` cells wide whose right-hand cell is (col, row).
fn place(m: &Mon, col: i32, row: i32, span: i32) -> (i32, i32) {
    origin(m, col + span - 1, row)
}

/// Width of a widget `span` cells wide, pixels.
fn width(s: f32, span: i32) -> i32 {
    let (sz, gap) = unit(s);
    span * sz + (span - 1) * gap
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

/// Where a widget is: its right-hand cell and how many cells it spans.
type Spot = (Cell, i32);

/// Two widgets would share a cell.
fn overlaps(a: Spot, b: Spot) -> bool {
    let ((am, ac, ar), aw) = a;
    let ((bm, bc, br), bw) = b;
    am == bm && ar == br && ac < bc + bw && bc < ac + aw
}

/// (col, row) moved into the grid of `m` for a widget `span` cells wide.
fn clamp_to(m: &Mon, col: i32, row: i32, span: i32) -> (i32, i32) {
    let (cols, rows) = grid(m);
    (col.min(cols - span).max(0), row.clamp(0, rows - 1))
}

/// The first free place of monitor `m` for a widget `span` cells wide: down the right-hand
/// column, then the next one.
fn free(m: usize, span: i32, taken: &[Spot], mons: &[Mon]) -> Option<Cell> {
    let (cols, rows) = grid(&mons[m]);
    (0..=(cols - span).max(0)).flat_map(|c| (0..rows).map(move |r| (m, c, r))).find(|c| !taken.iter().any(|t| overlaps((*c, span), *t)))
}

/// Where each widget goes: its cell from config.ini, moved onto a monitor that exists and
/// into its grid; a taken cell gives way to the next free place. config.ini keeps what it
/// says (a monitor that comes back gets its widgets back).
fn resolve(wants: &[DeskItem], mons: &[Mon]) -> Vec<Cell> {
    let mut out: Vec<Spot> = Vec::with_capacity(wants.len());
    for w in wants {
        let span = w.size.span();
        let m = if (w.mon as usize) < mons.len() { w.mon as usize } else { 0 };
        let (col, row) = clamp_to(&mons[m], w.col as i32, w.row as i32, span);
        let mut c = (m, col, row);
        if out.iter().any(|t| overlaps((c, span), *t)) {
            c = free(m, span, &out, mons).unwrap_or(c);
        }
        out.push((c, span));
    }
    out.into_iter().map(|(c, _)| c).collect()
}

/// Where each widget's body is on screen (its monitor's index and rect), as the live widgets
/// are laid out: the off-screen desktop render places them with it.
#[cfg_attr(not(aroot_dev), allow(dead_code))]
pub fn layout(items: &[DeskItem], mons: &[Mon]) -> Vec<(usize, RECT)> {
    if mons.is_empty() {
        return Vec::new();
    }
    resolve(items, mons)
        .into_iter()
        .zip(items)
        .map(|((m, col, row), w)| {
            let span = w.size.span();
            let (x, y) = place(&mons[m], col, row, span);
            (m, RECT { left: x, top: y, right: x + width(mons[m].s, span), bottom: y + unit(mons[m].s).0 })
        })
        .collect()
}

/// Where a small widget added now would go on the primary monitor: (column, row).
pub fn free_cell(items: &[DeskItem], mons: &[Mon]) -> (u16, u16) {
    if mons.is_empty() {
        return (0, 0);
    }
    let taken: Vec<Spot> = resolve(items, mons).into_iter().zip(items.iter().map(|w| w.size.span())).collect();
    free(0, 1, &taken, mons).map(|(_, c, r)| (c as u16, r as u16)).unwrap_or((0, 0))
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

/// The desktop is the front window (None: nothing or another window of ours is, which says
/// nothing). Aroot's own desktop (shell mode) counts as the desktop.
fn desktop_front() -> Option<bool> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return None;
        }
        if is_desktop(fg) {
            return Some(true);
        }
        if sysinfo::window_pid(fg) == GetCurrentProcessId() {
            return None;
        }
        Some(false)
    }
}

fn is_desktop(h: HWND) -> bool {
    sysinfo::is_desktop_class(&sysinfo::class_name(h))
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
    let host = GlassHost::new_under(bd, bg, pal.dark);
    Ok(Widget { kind: want.kind, size: want.size, want, at: (0, 0, 0), host, fg, surf, fonts, s: 1.0, x: 0, y: 0, sig: None, drag: None, slide: None, wall: WALL_UNKNOWN, glass: None })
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
        let sz = unit(self.s).0;
        RECT { left: self.x, top: self.y, right: self.x + width(self.s, self.span()), bottom: self.y + sz }
    }

    fn span(&self) -> i32 {
        self.size.span()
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
        let front = desktop_front().unwrap_or(true);
        Ok(Desk {
            gfx: crate::ui::dialog::shared_gfx()?,
            pal: *pal,
            dark_pal: dark_of(pal),
            style: WidgetStyle::Default,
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
        let (sz, m) = (unit(w.s).0, (MARGIN * w.s).ceil() as i32);
        w.host.place(x, y, width(w.s, w.span()), sz, RADIUS * w.s, false);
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
        let glass = self.glass_now();
        let Desk { gfx, pal, dark_pal, style, data, items, tone, .. } = self;
        let w = &mut items[i];
        let drag = w.dragged();
        // The wallpaper's colour: every look over clear glass takes it (the plate keeps the
        // content legible over it); an opaque surface (transparency off, contrast) doesn't.
        let wall = if pal.opaque.is_none() && !pal.hc { w.wall } else { WALL_UNKNOWN };
        let look = pal.look_key() ^ ((tone.to_bits() as u64) << 32) ^ w.s.to_bits() as u64 ^ look::key(*style, wall, glass, drag).rotate_left(13) ^ (w.span() as u64) << 61;
        let key = sig(w.kind, data, look);
        if w.sig == Some(key) {
            return;
        }
        let b = w.body();
        if w.sig.is_some() && cover.is_some_and(|c| c.left <= b.left && c.top <= b.top && c.right >= b.right && c.bottom >= b.bottom) {
            return;
        }
        let (s, sz, wd) = (w.s, unit(w.s).0 as f32, width(w.s, w.span()) as f32);
        let m = (MARGIN * s).ceil();
        if w.surf.resize((wd + 2.0 * m) as i32, (sz + 2.0 * m) as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*w.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let body = rf(m, m, m + wd, m + sz);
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
            draw::widget(gfx, &rt, &w.fonts, pal, s, w.kind, w.size, data, &lk, body);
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
        // A widget the front window no longer covers: its Liquid Glass captures and renders
        // again (it keeps none while covered; cheap when nothing changed).
        for w in &self.items {
            w.host.shown();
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
        let (sz, wd) = (unit(self.mons[m].s).0, width(self.mons[m].s, self.items[i].span()));
        let full = self.full.get(m).copied().unwrap_or(self.mons[m].area);
        let r = RECT { left: x, top: y, right: x + wd, bottom: y + sz };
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
            self.data.now = now();
            self.data.battery = read_battery();
            if let Some(f) = desktop_front() {
                self.front = f;
            }
            self.tone = if self.front { 0.0 } else { 1.0 };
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
            self.tone = if self.front { 0.0 } else { 1.0 };
            for i in 0..self.items.len() {
                let w = &mut self.items[i];
                let dragged = w.dragged();
                let moving = w.slide.take().is_some() | w.drag.take().is_some();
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
                Some(w) => {
                    w.want = *it;
                    w.size = it.size;
                }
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
        for (i, at) in cells.into_iter().enumerate() {
            let w = &mut self.items[i];
            w.at = at;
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
    /// (for a medium widget, its right-hand cell nearest to its right half).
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
        let (col, row) = nearest(&self.mons[m], b.right - half, cy);
        let (col, row) = clamp_to(&self.mons[m], col, row, w.span());
        (m, col, row)
    }

    /// The outline at `cell`, right under the dragged widget `i` (made the first time).
    fn show_outline(&mut self, i: usize, cell: Cell) {
        let mon = self.mons[cell.0];
        let key = (cell, mon.s.to_bits() ^ (self.items[i].span() as u32) << 30);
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
        let (below, span) = (self.items[i].host.hwnd, self.items[i].span());
        let Desk { gfx, outline, .. } = self;
        let Some(o) = outline.as_mut() else { return };
        let (sz, s, wd) = (unit(mon.s).0, mon.s, width(mon.s, span));
        let pad = (OUTLINE_PAD * s).ceil() as i32;
        if o.surf.resize(wd + 2 * pad, sz + 2 * pad).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*o.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw_outline(gfx, &rt, rf(pad as f32, pad as f32, (pad + wd) as f32, (pad + sz) as f32), s);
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

    /// Widget `i` was let go: into the nearest place of the monitor it is over. A widget
    /// already there takes the place this one came from if it fits there (same size), else the
    /// first free place.
    fn drop_at(&mut self, i: usize) {
        // Solid again at once (macOS: within two frames), the outline goes.
        self.items[i].host.set_opacity(1.0);
        self.hide_outline();
        let (old, new) = (self.items[i].at, self.cell_under(i));
        self.items[i].at = new;
        let mut moved = vec![i];
        let hit: Vec<usize> = (0..self.items.len()).filter(|&j| j != i && overlaps(self.items[j].spot(), self.items[i].spot())).collect();
        for j in hit {
            let span = self.items[j].span();
            let taken: Vec<Spot> = (0..self.items.len()).filter(|&k| k != j).map(|k| self.items[k].spot()).collect();
            let m = &self.mons[old.0];
            let (col, row) = clamp_to(m, old.1, old.2, span);
            let back = (old.0, col, row);
            let to = if !taken.iter().any(|t| overlaps((back, span), *t)) { Some(back) } else { free(old.0, span, &taken, &self.mons).or_else(|| free(self.items[j].at.0, span, &taken, &self.mons)) };
            if let Some(c) = to {
                self.items[j].at = c;
                moved.push(j);
            }
        }
        let still = crate::ui::appearance::reduce_motion();
        for k in moved {
            let w = &mut self.items[k];
            w.want = DeskItem { kind: w.kind, mon: w.at.0 as u8, col: w.at.1 as u16, row: w.at.2 as u16, size: w.size };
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
        if let Some(o) = d.outline.take() {
            unsafe {
                let _ = DestroyWindow(o.hwnd);
            }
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

/// The wallpaper (or how it is fitted, or the desktop colour) may have changed: decoded again
/// if it did (the Tinted style and the dimmed look take its colour).
pub fn wallpaper() {
    with(|d| d.want_wall());
}

/// Theme, accent, transparency or contrast changed.
pub fn set_palette(pal: &Palette) {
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
        let it = |kind, m, col, row| DeskItem { kind, mon: m, col, row, size: DeskSize::Small };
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
    fn widgets_from_another_display_land_on_the_main_one() {
        // The widgets of a config that had them on display 1, after the move to the main display
        // (config.ini sets `mon` 0): their cells kept, nothing shared, all on the main display.
        let main = [mon(1920, 1080, 1.0)];
        let it = |kind, col, row, size| DeskItem { kind, mon: 0, col, row, size };
        let wants = [it(DeskKind::Clock, 0, 0, DeskSize::Small), it(DeskKind::Calendar, 1, 0, DeskSize::Small), it(DeskKind::Batteries, 0, 1, DeskSize::Medium)];
        assert_eq!(resolve(&wants, &main), vec![(0, 0, 0), (0, 1, 0), (0, 0, 1)]);
        let rects = layout(&wants, &main);
        assert!(rects.iter().all(|(m, r)| *m == 0 && r.right <= 1920 && r.left >= 0 && r.bottom <= 1080));
        assert_eq!(rects[2].1.right - rects[2].1.left, width(1.0, 2));
        // Only the main display handed over (widgets_display=main): a stale index lands there too.
        let stale = [DeskItem { mon: 1, ..wants[0] }];
        assert_eq!(resolve(&stale, &main), vec![(0, 0, 0)]);
    }

    #[test]
    fn medium_widgets_take_two_cells() {
        let mons = [mon(1920, 1080, 1.0)];
        let m = &mons[0];
        let it = |kind, col, row, size| DeskItem { kind, mon: 0, col, row, size };
        // Its cell is the right-hand one; it reaches one column further left.
        assert_eq!(place(m, 0, 0, 2), origin(m, 1, 0));
        assert_eq!(width(1.0, 2), 344);
        assert_eq!(width(2.0, 2), 688);
        let wants = [
            it(DeskKind::Batteries, 0, 0, DeskSize::Medium),
            // Wants a cell the medium one covers: the next free place.
            it(DeskKind::Clock, 1, 0, DeskSize::Small),
            // A medium one at the left edge is moved in so both its cells fit.
            it(DeskKind::Calendar, 40, 1, DeskSize::Medium),
        ];
        let cells = resolve(&wants, &mons);
        assert_eq!(cells[0], (0, 0, 0));
        assert_eq!(cells[1], (0, 0, 1));
        let (cols, _) = grid(m);
        assert_eq!(cells[2], (0, cols - 2, 1));
        // A medium widget looking for room skips a column with no room next to it.
        let taken = [((0, 1, 0), 1)];
        assert_eq!(free(0, 2, &taken, &mons), Some((0, 0, 1)));
        // A small widget added goes under the medium one.
        assert_eq!(free_cell(&wants[..1], &mons), (0, 1));
        assert!(overlaps(((0, 0, 0), 2), ((0, 1, 0), 1)) && !overlaps(((0, 0, 0), 2), ((0, 2, 0), 1)) && !overlaps(((0, 0, 0), 2), ((0, 1, 1), 1)));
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
