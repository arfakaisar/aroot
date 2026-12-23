//! The desktop (vault: Shell Mode > Desktop, One Aroot): what the Finder shows under every
//! window. One window per monitor at the very bottom of the window order, and on the primary
//! monitor the items of the user's and the Public Desktop folders as macOS lays them out: a grid
//! from the top right, 64 DIP icons, white labels.
//!
//! Shell mode: the windows are opaque and show the wallpaper as Windows has set it. Companion
//! mode (Explorer runs, its icons hidden): the windows are layered and see-through (alpha 1/255,
//! so clicks still land on them), right above Explorer's desktop, which keeps drawing the
//! wallpaper; no wallpaper is decoded. `HWND_BOTTOM` puts a window right above the shell's
//! desktop window, and Show Desktop (Win+D) raises them under the widgets (`raise`).
//!
//! Safety (vault: Game and Anti-cheat Safety): no polling and no timers. The wallpaper is
//! decoded once per change (`WM_SETTINGCHANGE`, display change) on a short-lived thread; the
//! folders are read on a short-lived thread when a watcher thread, asleep on the folders' change
//! notifications, wakes; icons come from the Dock's icon workers. Drawing happens on input and on
//! those events only, and only the part that changed. Shell context-menu extensions are never
//! loaded: the right-click menu is Aroot's own. Hidden (nothing drawn) in game mode.
//!
//! Fullscreen detection: no single window of ours covers a whole monitor. Each monitor gets the
//! window `arootDesktop` (the monitor minus its last row) and a one-row window
//! `arootDesktopEdge` for that row (as the second-screen covers in `app/blank.rs`). Both classes
//! also count as "the desktop" for Aroot's own checks (`sysinfo::is_desktop_class`).

use std::collections::{HashMap, HashSet};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::{shell, sysinfo};
use crate::ui::gfx::*;
use crate::ui::icons::{IconLoader, Pixels};
use crate::util::log;

mod draw; // the wallpaper, the icons, the selection
pub mod grid; // the icon grid from the top right (pure, tested)
mod items; // the desktop folders, their watcher, open / rename / new folder
mod wall; // the wallpaper per monitor and its fit (pure maths tested)
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--desktop-render)

use grid::{Cell, Grid};
use items::Item;
#[cfg(aroot_dev)]
pub use shots::render_png;

/// The picture file each of these monitors shows (None: a plain colour). Needs COM on the calling
/// thread; never on the UI thread.
pub fn wallpapers(mons: &[RECT]) -> Vec<Option<String>> {
    wall::resolve(mons).into_iter().map(|s| s.paths.into_iter().next()).collect()
}

/// Small pictures for Mission Control's desktop tiles: for each desktop's own wallpaper file
/// (None: what monitor `mon` shows) what it depends on, and its `w` x `h` pixels unless that key
/// is in `known` already. Same files share one decode. Same thread rules as `wallpapers`.
pub fn wall_tiles(mon: RECT, own: &[Option<String>], (w, h): (i32, i32), known: &[String]) -> Vec<(String, Option<Vec<u32>>)> {
    let Some(base) = wall::resolve(&[mon]).into_iter().next() else { return vec![(String::new(), None); own.len()] };
    let area = RECT { left: 0, top: 0, right: w, bottom: h };
    // (Centred, tiled and spanned pictures are laid out in screen pixels: a tile is just filled.)
    let fit = match base.fit {
        wall::Fit::Fit | wall::Fit::Stretch => base.fit,
        _ => wall::Fit::Fill,
    };
    // All the same: no desktop has its own, so what this monitor shows (monitors can differ).
    let shared = own.windows(2).all(|p| p[0] == p[1]);
    let mut seen: Vec<String> = known.to_vec();
    own.iter()
        .map(|p| {
            let mut paths = base.paths.clone();
            // (No picture on the monitor: a plain colour, whatever file is still noted.)
            if let Some(p) = p.as_ref().filter(|_| !shared && !base.paths.is_empty()) {
                paths.insert(0, p.clone());
            }
            let src = wall::Source { paths, fit, bg: base.bg, mon: area, area };
            let key = wall::key(std::slice::from_ref(&src));
            if seen.contains(&key) {
                return (key, None);
            }
            seen.push(key.clone());
            let px = wall::compose(&src).px;
            (key, Some(px))
        })
        .collect()
}

/// The desktop window's class (`sysinfo::OWN_DESKTOP_CLASS`): Aroot's own "desktop in front"
/// checks know it; a fullscreen detector should leave it out.
const CLASS: PCWSTR = w!("arootDesktop");
/// The one-row window under it, the monitor's last row (`sysinfo::OWN_DESKTOP_EDGE_CLASS`).
const EDGE_CLASS: PCWSTR = w!("arootDesktopEdge");
const MSG_CLASS: PCWSTR = w!("arootDesktopMsg");

/// Posted to the app's control window: wParam = `DT_*`.
pub const WM_APP_DESKTOP: u32 = WM_APP + 160;
/// The desktop came to the front (a click on it): the app treats it as a foreground change
/// (its own windows are not reported by the foreground hook).
pub const DT_FRONT: usize = 1;
/// Right click: the desktop's menu (lParam 1 = on items, 0 = on the empty desktop).
pub const DT_MENU: usize = 2;
/// Workers and the edit field post these to the component's own windows.
const WM_DT_ICONS: u32 = WM_APP + 161;
const WM_DT_SCAN: u32 = WM_APP + 162;
const WM_DT_WALL: u32 = WM_APP + 163;
const WM_DT_WATCH: u32 = WM_APP + 164;
const WM_DT_ACTIVE: u32 = WM_APP + 165;
/// A name field is done: wParam 1 = rename, lParam = the field.
const WM_DT_EDIT_END: u32 = WM_APP + 166;
/// The new windows' wallpaper is late: they show without it (one-shot, on the message window).
const WALL_WAIT_TIMER: usize = 0x4457;
const WALL_WAIT_MS: u32 = 3000;
/// Return / Open on a selection opens at most this many items (Ctrl+A, Return).
const MAX_OPEN: usize = 16;

/// Movement before a press becomes a drag (DIP).
const DRAG_SLOP: f32 = 4.0;
/// Shown until the wallpaper is decoded (and around a picture that does not fill).
const NO_WALL: D2D1_COLOR_F = D2D1_COLOR_F { r: 0.16, g: 0.18, b: 0.22, a: 1.0 };
/// Companion mode: Explorer's wallpaper shows through; 1/255 keeps every pixel clickable (a fully
/// clear pixel of a layered window lets the click through to Explorer's desktop).
const SEE_THROUGH: D2D1_COLOR_F = D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 1.0 / 255.0 };

thread_local! {
    /// Our own call moves the windows up the order (Show Desktop): `WM_WINDOWPOSCHANGING` lets it.
    static RAISING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One monitor: the wallpaper window and the row under it.
struct Screen {
    hwnd: HWND,
    edge: HWND,
    mon: RECT,
    s: f32,
    surf: Surface,
    wall: Option<ID2D1Bitmap>,
    /// The wallpaper's last row (the edge window shows it).
    edge_row: Vec<u32>,
    /// The icons' bitmaps for this surface, by item key (only the primary shows icons).
    bitmaps: HashMap<String, ID2D1Bitmap>,
    /// What must be drawn again (surface pixels).
    dirty: Option<RECT>,
}

/// A press of the left button: on an item (maybe the start of a drag) or on the empty desktop
/// (a rubber band).
struct Press {
    x: i32,
    y: i32,
    hit: Option<usize>,
    moved: bool,
    /// The selection when the band started (Ctrl adds to it).
    base: Vec<bool>,
}

/// The inline rename field.
struct Edit {
    hwnd: HWND,
    item: usize,
    font: HFONT,
}

struct Desktop {
    gfx: Gfx,
    pal: Palette,
    /// A message-only window: the workers post here.
    msg: HWND,
    screens: Vec<Screen>,
    /// The icon area on the primary (under the menu bar, above the Dock) and its grid.
    grid: Grid,
    /// The widgets' rects: no icon goes under one.
    widgets: Vec<RECT>,
    icons_on: bool,
    items: Vec<Item>,
    cells: Vec<Cell>,
    sel: Vec<bool>,
    labels: Vec<Option<draw::Label>>,
    label_fmt: Option<(f32, IDWriteTextFormat, IDWriteInlineObject)>,
    focus: Option<usize>,
    /// desktop.txt: every item's cell.
    saved: HashMap<String, Cell>,
    /// It is there but could not be read: nothing is written over it until it was.
    unread: bool,
    loader: IconLoader,
    /// Icons by item key (pixels at `icon_px`), and the ones asked for.
    px: HashMap<String, Pixels>,
    asked: HashSet<String>,
    icon_px: i32,
    press: Option<Press>,
    band: Option<RECT>,
    drag: Option<(i32, i32)>,
    edit: Option<Edit>,
    /// A folder just made: renamed as soon as it shows up.
    rename_next: Option<String>,
    /// Where a new folder made from the menu goes.
    menu_cell: Option<Cell>,
    front: bool,
    visible: bool,
    /// Companion mode: layered see-through windows, no wallpaper (`Spec::companion`).
    layered: bool,
    /// Show Desktop has them raised under the widgets.
    raised: bool,
    scan_gen: u64,
    wall_gen: u64,
    wall_key: String,
    /// Something changed while hidden: done when shown again.
    stale_wall: bool,
    stale_scan: bool,
    dirs: Vec<String>,
    watcher: Option<items::Watcher>,
    /// A scan is running; another was asked for meanwhile (it runs when this one lands).
    scanning: bool,
    scan_again: bool,
    /// Shell mode, monitors changed: the new windows wait (hidden) for their wallpaper while
    /// the old ones stay up, instead of a grey desktop until the picture is decoded again.
    wall_wait: bool,
    retired: Vec<Screen>,
}

thread_local! {
    static DESKTOP: std::cell::RefCell<Option<Desktop>> = const { std::cell::RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Desktop) -> R) -> Option<R> {
    DESKTOP.with(|c| match c.try_borrow_mut() {
        Ok(mut d) => d.as_mut().map(f),
        Err(_) => None,
    })
}

fn union(a: Option<RECT>, b: RECT) -> RECT {
    match a {
        Some(a) => RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) },
        None => b,
    }
}

fn norm(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x) + 1, bottom: a.y.max(b.y) + 1 }
}

fn positions_file() -> std::path::PathBuf {
    crate::config::dir().join("desktop.txt")
}

/// The icons' places (none yet: no file). Err = the file is there but can't be read now.
fn load_positions(file: &std::path::Path) -> std::io::Result<HashMap<String, Cell>> {
    match std::fs::read(file) {
        // (A line that isn't text any more doesn't cost the others.)
        Ok(t) => Ok(grid::parse(&String::from_utf8_lossy(&t))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
        Err(e) => Err(e),
    }
}

/// What the app hands over.
pub struct Spec<'a> {
    pub pal: &'a Palette,
    /// Every monitor (whole rect, scale), the primary first.
    pub mons: Vec<(RECT, f32)>,
    /// Where icons may be on the primary: under the menu bar, above the Dock.
    pub area: RECT,
    /// Settings: "Show desktop icons".
    pub icons: bool,
    /// The widgets' rects (icons keep out of them).
    pub widgets: Vec<RECT>,
    /// false in game mode and while the interface is hidden.
    pub visible: bool,
    /// Companion mode: Explorer draws the wallpaper under see-through windows.
    pub companion: bool,
}

// ---------------------------------------------------------------- windows

unsafe fn register() {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let classes: [(PCWSTR, WNDPROC, bool); 3] = [(CLASS, Some(wndproc), true), (EDGE_CLASS, Some(edge_proc), false), (MSG_CLASS, Some(msg_proc), false)];
    for (name, proc_, dbl) in classes {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: if dbl { CS_DBLCLKS } else { WNDCLASS_STYLES(0) },
            lpfnWndProc: proc_,
            hInstance: hinst.into(),
            hCursor: arrow_cursor(),
            lpszClassName: name,
            ..Default::default()
        };
        // Fails once the class exists: fine.
        RegisterClassExW(&wc);
    }
}

/// The two windows of a monitor, created hidden at the bottom of the window order. Layered
/// (companion mode): one see-through window, no edge row (Explorer's desktop shows there).
unsafe fn create_screen(gfx: &Gfx, mon: RECT, s: f32, layered: bool) -> Result<Screen> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let (w, h) = (mon.right - mon.left, mon.bottom - mon.top);
    let ex = if layered { WS_EX_TOOLWINDOW | WS_EX_LAYERED } else { WS_EX_TOOLWINDOW };
    let hwnd = CreateWindowExW(ex, CLASS, w!("aroot desktop"), WS_POPUP | WS_CLIPCHILDREN, mon.left, mon.top, w, h - 1, None, None, Some(hinst.into()), None)?;
    let edge = if layered {
        HWND::default()
    } else {
        match CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, EDGE_CLASS, w!("aroot desktop edge"), WS_POPUP, mon.left, mon.bottom - 1, w, 1, None, None, Some(hinst.into()), None) {
            Ok(e) => e,
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                return Err(e);
            }
        }
    };
    let surf = match Surface::new(gfx, w, h - 1) {
        Ok(s) => s,
        Err(e) => {
            let _ = DestroyWindow(hwnd);
            if !edge.is_invalid() {
                let _ = DestroyWindow(edge);
            }
            return Err(e);
        }
    };
    for x in [hwnd, edge].into_iter().filter(|x| !x.is_invalid()) {
        // No fade when it first shows (it is the desktop, not a window that opens).
        let on: BOOL = TRUE;
        let _ = DwmSetWindowAttribute(x, DWMWA_TRANSITIONS_FORCEDISABLED, &on as *const _ as *const _, std::mem::size_of::<BOOL>() as u32);
    }
    Ok(Screen { hwnd, edge, mon, s, surf, wall: None, edge_row: Vec::new(), bitmaps: HashMap::new(), dirty: None })
}

impl Screen {
    fn destroy(self) {
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
            if !self.edge.is_invalid() {
                let _ = DestroyWindow(self.edge);
            }
        }
    }

    fn mark(&mut self, r: RECT) {
        self.dirty = Some(union(self.dirty, r));
    }

    fn mark_all(&mut self) {
        self.dirty = Some(RECT { left: 0, top: 0, right: self.surf.w, bottom: self.surf.h });
    }
}

impl Desktop {
    fn new(pal: &Palette) -> Result<Desktop> {
        unsafe { register() };
        let gfx = Gfx::new()?;
        let hinst = unsafe { GetModuleHandleW(None).unwrap_or_default() };
        let msg = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), MSG_CLASS, w!("aroot desktop events"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(hinst.into()), None)? };
        let loader = IconLoader::new(msg, WM_DT_ICONS);
        let saved = load_positions(&positions_file());
        if let Err(e) = &saved {
            log(&format!("desktop: cannot read the icons' places yet: {e}"));
        }
        Ok(Desktop {
            gfx,
            pal: *pal,
            msg,
            screens: Vec::new(),
            grid: Grid { area: RECT::default(), s: 1.0 },
            widgets: Vec::new(),
            icons_on: true,
            items: Vec::new(),
            cells: Vec::new(),
            sel: Vec::new(),
            labels: Vec::new(),
            label_fmt: None,
            focus: None,
            unread: saved.is_err(),
            saved: saved.unwrap_or_default(),
            loader,
            px: HashMap::new(),
            asked: HashSet::new(),
            icon_px: 64,
            press: None,
            band: None,
            drag: None,
            edit: None,
            rename_next: None,
            menu_cell: None,
            front: false,
            visible: false,
            layered: false,
            raised: false,
            scan_gen: 0,
            wall_gen: 0,
            wall_key: String::new(),
            stale_wall: false,
            stale_scan: false,
            dirs: Vec::new(),
            watcher: None,
            scanning: false,
            scan_again: false,
            wall_wait: false,
            retired: Vec::new(),
        })
    }

    fn owns(&self, h: HWND) -> bool {
        self.screens.iter().chain(&self.retired).any(|s| s.hwnd == h || s.edge == h) || self.edit.as_ref().is_some_and(|e| e.hwnd == h)
    }

    fn apply(&mut self, spec: Spec) {
        self.pal = *spec.pal;
        let same = spec.companion == self.layered && spec.mons.len() == self.screens.len() && spec.mons.iter().zip(&self.screens).all(|((m, s), sc)| *m == sc.mon && (*s - sc.s).abs() < 0.01);
        if !same {
            self.end_edit(false);
            // The window with the capture is destroyed here, and its WM_CAPTURECHANGED can't
            // reach us (the desktop is borrowed): a press or drag ends now.
            self.cancel_press();
            // Shell mode with the desktop up: the old windows (their wallpaper drawn) stay until
            // the new ones have theirs (`end_wall_wait`).
            let keep = !spec.companion && !self.layered && spec.visible && self.visible && !self.wall_wait;
            let old = std::mem::take(&mut self.screens);
            for sc in old {
                if keep {
                    // Seen, not used: clicks wait for the new windows.
                    unsafe {
                        let _ = EnableWindow(sc.hwnd, false);
                    }
                    self.retired.push(sc);
                } else {
                    sc.destroy();
                }
            }
            self.layered = spec.companion;
            self.raised = false;
            self.wall_wait = !self.layered;
            if self.wall_wait {
                unsafe {
                    // Should the picture never come (no worker), they show without it.
                    SetTimer(Some(self.msg), WALL_WAIT_TIMER, WALL_WAIT_MS, None);
                }
            }
            for &(m, s) in &spec.mons {
                match unsafe { create_screen(&self.gfx, m, s, self.layered) } {
                    Ok(sc) => self.screens.push(sc),
                    Err(e) => log(&format!("desktop: {e}")),
                }
            }
            // New surfaces (hidden): the wallpaper is laid out again for them, and they are
            // shown below if the desktop is visible.
            self.visible = false;
            self.wall_key.clear();
            self.want_wall();
        }
        let s = spec.mons.first().map(|m| m.1).unwrap_or(1.0);
        let grid = Grid { area: spec.area, s };
        let icons_changed = spec.icons != self.icons_on;
        self.icons_on = spec.icons;
        if grid != self.grid || spec.widgets != self.widgets || icons_changed {
            self.grid = grid;
            self.widgets = spec.widgets;
            self.relabel();
            self.layout();
        }
        if self.icons_on && self.watcher.is_none() {
            self.dirs = items::desktop_dirs();
            self.watcher = items::Watcher::start(&self.dirs, self.msg, WM_DT_WATCH);
            self.rescan();
        } else if !self.icons_on && self.watcher.is_some() {
            self.watcher = None;
            self.items.clear();
            self.layout();
        }
        for sc in &mut self.screens {
            sc.mark_all();
        }
        if spec.visible != self.visible {
            self.show(spec.visible);
        } else {
            self.flush();
        }
    }

    fn show(&mut self, on: bool) {
        self.visible = on;
        if on {
            if std::mem::take(&mut self.stale_wall) {
                self.want_wall();
            }
            if std::mem::take(&mut self.stale_scan) {
                self.rescan();
            }
            for sc in &mut self.screens {
                sc.mark_all();
            }
            self.flush();
            if !self.wall_wait {
                self.show_windows();
            }
        } else {
            self.cancel_press();
            self.end_edit(false);
            for sc in &self.screens {
                for h in [sc.edge, sc.hwnd].into_iter().filter(|h| !h.is_invalid()) {
                    unsafe {
                        let _ = ShowWindow(h, SW_HIDE);
                    }
                }
            }
            // Hidden means every window (game mode): the old ones go now.
            self.end_wall_wait();
        }
    }

    fn show_windows(&mut self) {
        for sc in &self.screens {
            for h in [sc.hwnd, sc.edge].into_iter().filter(|h| !h.is_invalid()) {
                unsafe {
                    let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
        }
        self.sink();
    }

    /// The new windows have their wallpaper (or waited long enough): they show, the old go.
    fn end_wall_wait(&mut self) {
        if !std::mem::take(&mut self.wall_wait) {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.msg), WALL_WAIT_TIMER);
        }
        if self.visible {
            self.show_windows();
        }
        if self.retired.is_empty() {
            return;
        }
        for sc in self.retired.drain(..) {
            sc.destroy();
        }
        // The shell window went with the old primary (Windows lets it go no other way): the
        // new one takes over.
        if let Some(sc) = self.screens.first().filter(|_| !self.layered) {
            crate::shell::set_desktop_hwnd(sc.hwnd);
        }
    }

    // ------------------------------------------------------------ wallpaper

    /// Find out (on a worker) whether the wallpaper changed; decoded only if it did.
    fn want_wall(&mut self) {
        // Companion mode: Explorer draws the wallpaper.
        if self.screens.is_empty() || self.layered {
            return;
        }
        // Hidden (game mode) with a wallpaper already there: looked at once shown again.
        if !self.visible && !self.wall_key.is_empty() {
            self.stale_wall = true;
            return;
        }
        self.wall_gen += 1;
        wall::spawn(self.wall_gen, self.screens.iter().map(|s| s.mon).collect(), self.wall_key.clone(), self.msg, WM_DT_WALL);
    }

    fn take_wall(&mut self) {
        let Some((gen, key, pics)) = wall::take() else { return };
        if gen != self.wall_gen {
            return;
        }
        self.wall_key = key;
        for (sc, pic) in self.screens.iter_mut().zip(pics) {
            if !pic.file && crate::util::debug() {
                log(&format!("desktop: plain colour on {:?} (no picture, or it could not be read)", sc.mon));
            }
            sc.wall = picture_bitmap(&sc.surf.rt, &pic);
            sc.edge_row = pic.px[((pic.h - 1) * pic.w) as usize..].to_vec();
            sc.mark_all();
            unsafe {
                let _ = InvalidateRect(Some(sc.edge), None, false);
            }
        }
        self.flush();
        self.end_wall_wait();
    }

    // ------------------------------------------------------------ items

    fn rescan(&mut self) {
        if !self.icons_on {
            return;
        }
        if !self.visible && !self.items.is_empty() {
            self.stale_scan = true;
            return;
        }
        // One scan at a time (a burst of changes, a new folder): one asked for meanwhile runs
        // when the running one lands.
        if self.scanning {
            self.scan_again = true;
            return;
        }
        self.scan_gen = items::next_scan();
        self.scanning = items::spawn_scan(self.scan_gen, self.dirs.clone(), self.msg, WM_DT_SCAN);
    }

    fn take_scan(&mut self) {
        let Some((gen, list, read)) = items::take_scan() else { return };
        if gen == self.scan_gen {
            self.scanning = false;
        }
        let again = std::mem::take(&mut self.scan_again);
        if gen == self.scan_gen && self.icons_on {
            self.set_items(list, &read);
            // The new folder: renamed once a scan has it (an older scan may land first).
            if let Some(i) = self.rename_next.as_ref().and_then(|k| self.items.iter().position(|it| it.key == *k)) {
                self.rename_next = None;
                self.select_only(Some(i));
                self.begin_edit(i);
            } else if !again {
                self.rename_next = None;
            }
            self.flush();
        }
        if again {
            self.rescan();
        }
    }

    /// A new list of items: the selection follows the items it was on, and a rename in progress
    /// stays open while its item is still there (the watcher's scan after New Folder, a download
    /// landing during F2).
    fn set_items(&mut self, list: Vec<Item>, read: &[String]) {
        if list == self.items {
            return;
        }
        // Icons of items whose file changed (saved over, replaced) are read again; the old one
        // shows until the new one is in.
        let stamps: HashMap<&str, u64> = self.items.iter().map(|o| (o.key.as_str(), o.stamp)).collect();
        for it in &list {
            if stamps.get(it.key.as_str()).is_some_and(|s| *s != it.stamp) {
                self.asked.remove(&it.key);
            }
        }
        if list.len() == self.items.len() && list.iter().zip(&self.items).all(|(a, b)| a.key == b.key && a.name == b.name && a.path == b.path && a.folder == b.folder) {
            // Only file times changed: nothing moves or is labelled again.
            self.items = list;
            self.want_icons();
            return;
        }
        let chosen: HashSet<String> = self.items.iter().zip(&self.sel).filter(|(_, s)| **s).map(|(i, _)| i.key.clone()).collect();
        let focus = self.focus.and_then(|f| self.items.get(f)).map(|i| i.key.clone());
        let editing = self.edit.as_ref().and_then(|e| self.items.get(e.item)).and_then(|it| list.iter().position(|i| i.key == it.key));
        if editing.is_none() {
            self.end_edit(false);
        }
        self.items = list;
        if let (Some(e), Some(i)) = (self.edit.as_mut(), editing) {
            e.item = i;
        }
        self.sel = self.items.iter().map(|i| chosen.contains(&i.key)).collect();
        self.focus = focus.and_then(|k| self.items.iter().position(|i| i.key == k));
        // Positions of items that are gone are forgotten (as Explorer does); only in folders
        // that were read (a share that is offline, a folder being moved: they come back).
        let keys: HashSet<&String> = self.items.iter().map(|i| &i.key).collect();
        let before = self.saved.len();
        self.saved.retain(|k, _| keys.contains(k) || !items::under(k, read));
        let pruned = self.saved.len() != before;
        // Icons of items that are gone are let go (and read again should one come back).
        self.px.retain(|k, _| keys.contains(k));
        self.asked.retain(|k| keys.contains(k));
        if let Some(sc) = self.screens.first_mut() {
            sc.bitmaps.retain(|k, _| keys.contains(k));
        }
        self.relabel();
        self.layout_and_save(pruned);
        self.want_icons();
    }

    fn relabel(&mut self) {
        let s = self.grid.s;
        if self.label_fmt.as_ref().is_none_or(|(fs, _, _)| (*fs - s).abs() > 0.001) {
            self.label_fmt = draw::label_format(&self.gfx, s).ok().map(|(f, sign)| (s, f, sign));
        }
        let Some((_, fmt, _)) = &self.label_fmt else { return };
        self.labels = self.items.iter().map(|it| draw::label(&self.gfx, fmt, &it.name, s)).collect();
        let px = (grid::ICON * s).round() as i32;
        if px != self.icon_px {
            self.icon_px = px;
            self.px.clear();
            self.asked.clear();
            for sc in &mut self.screens {
                sc.bitmaps.clear();
            }
            self.want_icons();
        }
    }

    fn want_icons(&mut self) {
        for it in &self.items {
            if self.asked.insert(it.key.clone()) {
                self.loader.request(&it.path, vec![self.icon_px]);
            }
        }
    }

    fn take_icons(&mut self) {
        let mut got: HashSet<String> = HashSet::new();
        for r in self.loader.drain() {
            let key = r.req.to_lowercase();
            // An answer for an item that has gone meanwhile is not kept.
            if !self.asked.contains(&key) {
                continue;
            }
            for (sz, px) in r.px {
                if sz == self.icon_px {
                    if let Some(px) = px {
                        self.px.insert(key.clone(), px);
                        if let Some(sc) = self.screens.first_mut() {
                            sc.bitmaps.remove(&key);
                        }
                        got.insert(key.clone());
                    }
                }
            }
        }
        if !got.is_empty() {
            self.make_bitmaps();
            // Only those items are drawn again (not the whole screen per icon at startup).
            for i in 0..self.items.len() {
                if got.contains(&self.items[i].key) {
                    self.mark_item(i);
                }
            }
            self.flush();
        }
    }

    /// Bitmaps for the primary's surface of every icon that has pixels.
    fn make_bitmaps(&mut self) {
        let Some(sc) = self.screens.first_mut() else { return };
        for (k, px) in &self.px {
            if !sc.bitmaps.contains_key(k) {
                if let Some(b) = crate::ui::icons::to_bitmap(&sc.surf.rt, px) {
                    sc.bitmaps.insert(k.clone(), b);
                }
            }
        }
    }

    fn blocked(&self) -> Vec<Cell> {
        self.grid.blocked(&self.widgets)
    }

    fn layout(&mut self) {
        self.layout_and_save(false);
    }

    /// Every item's cell; desktop.txt is written when items got their first cell (or `force`).
    fn layout_and_save(&mut self, force: bool) {
        if self.unread {
            if let Ok(saved) = load_positions(&positions_file()) {
                (self.saved, self.unread) = (saved, false);
            }
        }
        let keys: Vec<String> = self.items.iter().map(|i| i.key.clone()).collect();
        let blocked = self.blocked();
        let (cells, added) = grid::place(&keys, &mut self.saved, self.grid.dims(), &blocked);
        self.cells = cells;
        self.place_edit();
        if added || force {
            self.save_positions();
        }
        if let Some(sc) = self.screens.first_mut() {
            sc.mark_all();
        }
    }

    fn save_positions(&self) {
        if self.unread {
            // What is in the file is not known: it stays.
            return;
        }
        if let Err(e) = crate::config::write_atomic(&positions_file(), grid::format(&self.saved).as_bytes()) {
            log(&format!("desktop: cannot save positions: {e}"));
        }
    }

    // ------------------------------------------------------------ drawing

    /// The primary's screen rect of item `i` (with the dragged copy when it is dragged).
    fn item_bounds(&self, i: usize) -> RECT {
        let b = draw::bounds(&self.grid, self.cells[i], self.labels.get(i).and_then(|l| l.as_ref()));
        match self.drag {
            Some((dx, dy)) if self.sel.get(i) == Some(&true) => union(Some(b), RECT { left: b.left + dx, top: b.top + dy, right: b.right + dx, bottom: b.bottom + dy }),
            _ => b,
        }
    }

    /// Redraw screen rect `r` on the primary.
    fn mark_screen(&mut self, r: RECT) {
        if let Some(sc) = self.screens.first_mut() {
            let (ox, oy) = (sc.mon.left, sc.mon.top);
            sc.mark(RECT { left: r.left - ox, top: r.top - oy, right: r.right - ox, bottom: r.bottom - oy });
        }
    }

    fn mark_item(&mut self, i: usize) {
        if i < self.cells.len() {
            let b = self.item_bounds(i);
            self.mark_screen(b);
        }
    }

    fn mark_selected(&mut self) {
        for i in 0..self.items.len() {
            if self.sel[i] {
                self.mark_item(i);
            }
        }
    }

    /// Draw what changed and let Windows show it.
    fn flush(&mut self) {
        if !self.visible {
            return;
        }
        self.make_bitmaps();
        for k in 0..self.screens.len() {
            let Some(d) = self.screens[k].dirty.take() else { continue };
            let sc = &self.screens[k];
            let d = RECT { left: d.left.max(0), top: d.top.max(0), right: d.right.min(sc.surf.w), bottom: d.bottom.min(sc.surf.h) };
            if d.right <= d.left || d.bottom <= d.top {
                continue;
            }
            self.render(k, Some(d));
            let sc = &self.screens[k];
            if self.layered {
                // Only the part that changed goes to the compositor.
                sc.surf.present_dirty(sc.hwnd, sc.mon.left, sc.mon.top, d);
            } else {
                unsafe {
                    let _ = InvalidateRect(Some(sc.hwnd), Some(&d), false);
                }
            }
        }
    }

    /// Draw screen `k` (only `clip`, surface pixels, when given).
    fn render(&self, k: usize, clip: Option<RECT>) {
        let sc = &self.screens[k];
        let rt: &ID2D1RenderTarget = &sc.surf.rt;
        let icons = (k == 0 && self.icons_on).then(|| draw::Icons {
            grid: self.grid,
            items: &self.items,
            cells: &self.cells,
            sel: &self.sel,
            labels: &self.labels,
            bitmaps: &sc.bitmaps,
            band: self.band,
            drag: self.drag,
            front: self.front,
            editing: self.edit.as_ref().map(|e| e.item),
            pal: &self.pal,
        });
        let (wall, bg) = if self.layered { (None, SEE_THROUGH) } else { (sc.wall.as_ref(), NO_WALL) };
        let scene = draw::Scene { origin: (sc.mon.left, sc.mon.top), wall, bg, icons, clip };
        unsafe {
            rt.BeginDraw();
            if let Some(c) = clip {
                rt.PushAxisAlignedClip(&rf(c.left as f32, c.top as f32, c.right as f32, c.bottom as f32), D2D1_ANTIALIAS_MODE_ALIASED);
            }
            draw::scene(rt, &scene);
            if clip.is_some() {
                rt.PopAxisAlignedClip();
            }
            let _ = rt.EndDraw(None, None);
        }
    }

    fn paint(&self, hwnd: HWND, hdc: HDC) {
        if let Some(sc) = self.screens.iter().chain(&self.retired).find(|s| s.hwnd == hwnd) {
            sc.surf.blit(hdc);
        } else if let Some(sc) = self.screens.iter().chain(&self.retired).find(|s| s.edge == hwnd) {
            paint_row(hdc, &sc.edge_row);
        }
    }

    // ------------------------------------------------------------ selection

    fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.icons_on {
            return None;
        }
        // The last drawn is on top.
        (0..self.items.len().min(self.cells.len())).rev().find(|&i| draw::hits(&self.grid, self.cells[i], self.labels.get(i).and_then(|l| l.as_ref()), x as f32, y as f32))
    }

    fn set_sel(&mut self, new: Vec<bool>) {
        for i in 0..self.items.len() {
            if new.get(i) != self.sel.get(i) {
                self.mark_item(i);
            }
        }
        self.sel = new;
        self.sel.resize(self.items.len(), false);
    }

    fn select_only(&mut self, i: Option<usize>) {
        let new = (0..self.items.len()).map(|k| Some(k) == i).collect();
        self.set_sel(new);
        if i.is_some() {
            self.focus = i;
        }
    }

    fn selected_paths(&self) -> Vec<String> {
        self.items.iter().zip(&self.sel).filter(|(_, s)| **s).map(|(i, _)| i.path.clone()).collect()
    }

    // ------------------------------------------------------------ mouse

    fn press(&mut self, p: POINT, ctrl: bool, shift: bool) {
        self.end_edit(true);
        let hit = self.item_at(p.x, p.y);
        match hit {
            Some(i) if ctrl => {
                let mut new = self.sel.clone();
                new[i] = !new[i];
                self.set_sel(new);
                self.focus = Some(i);
            }
            Some(i) if shift => {
                let mut new = self.sel.clone();
                new[i] = true;
                self.set_sel(new);
                self.focus = Some(i);
            }
            Some(i) if !self.sel[i] => self.select_only(Some(i)),
            Some(i) => self.focus = Some(i),
            None if !(ctrl || shift) => self.select_only(None),
            None => {}
        }
        self.press = Some(Press { x: p.x, y: p.y, hit, moved: false, base: self.sel.clone() });
        self.flush();
    }

    fn move_to(&mut self, p: POINT) {
        let Some(pr) = &mut self.press else { return };
        let slop = (DRAG_SLOP * self.grid.s).round() as i32;
        if !pr.moved && (p.x - pr.x).abs() <= slop && (p.y - pr.y).abs() <= slop {
            return;
        }
        pr.moved = true;
        let (sx, sy, hit) = (pr.x, pr.y, pr.hit);
        if hit.is_some() {
            // Dragging the selection: the copies follow the pointer.
            self.mark_selected();
            self.drag = Some((p.x - sx, p.y - sy));
            self.mark_selected();
        } else {
            let band = norm(POINT { x: sx, y: sy }, p);
            let old = self.band.replace(band);
            let pad = (2.0 * self.grid.s).ceil() as i32;
            let r = union(old, band);
            self.mark_screen(RECT { left: r.left - pad, top: r.top - pad, right: r.right + pad, bottom: r.bottom + pad });
            let base = self.press.as_ref().map(|p| p.base.clone()).unwrap_or_default();
            let new: Vec<bool> = (0..self.items.len())
                .map(|i| base.get(i) == Some(&true) || (i < self.cells.len() && draw::touches(&self.grid, self.cells[i], self.labels.get(i).and_then(|l| l.as_ref()), band)))
                .collect();
            self.set_sel(new);
        }
        self.flush();
    }

    fn release(&mut self) {
        let Some(pr) = self.press.take() else { return };
        if let Some((dx, dy)) = self.drag {
            self.mark_selected();
            self.drop_selection(dx, dy);
            self.drag = None;
            self.mark_selected();
        } else if let Some(b) = self.band.take() {
            let pad = (2.0 * self.grid.s).ceil() as i32;
            self.mark_screen(RECT { left: b.left - pad, top: b.top - pad, right: b.right + pad, bottom: b.bottom + pad });
        } else if let Some(i) = pr.hit {
            // A plain click on one of several selected items selects just it.
            let mods = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 || GetKeyState(VK_SHIFT.0 as i32) < 0 };
            if !pr.moved && !mods && self.sel.iter().filter(|s| **s).count() > 1 {
                self.select_only(Some(i));
            }
        }
        self.flush();
    }

    fn cancel_press(&mut self) {
        if self.press.take().is_some() {
            if self.drag.is_some() {
                self.mark_selected();
                self.drag = None;
            }
            if let Some(b) = self.band.take() {
                let pad = (2.0 * self.grid.s).ceil() as i32;
                self.mark_screen(RECT { left: b.left - pad, top: b.top - pad, right: b.right + pad, bottom: b.bottom + pad });
            }
            self.flush();
        }
    }

    /// The dragged selection lands in the cells under it (a taken cell: the nearest free one);
    /// the new places are saved.
    fn drop_selection(&mut self, dx: i32, dy: i32) {
        let moved: Vec<usize> = (0..self.items.len()).filter(|&i| self.sel[i]).collect();
        let targets: Vec<Cell> = moved
            .iter()
            .map(|&i| {
                let r = self.grid.rect(self.cells[i]);
                self.grid.nearest((r.left + r.right) / 2 + dx, (r.top + r.bottom) / 2 + dy)
            })
            .collect();
        let blocked = self.blocked();
        grid::drop_on(&mut self.cells, &moved, &targets, self.grid.dims(), &blocked);
        for &i in &moved {
            self.saved.insert(self.items[i].key.clone(), self.cells[i]);
        }
        self.save_positions();
    }

    // ------------------------------------------------------------ keyboard

    /// `repeat`: the key is held down. Only the arrows go on then.
    fn key(&mut self, vk: VIRTUAL_KEY, repeat: bool) -> bool {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 };
        match vk {
            VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT => self.arrow(vk),
            _ if repeat => return false,
            VK_RETURN => self.open_selected(),
            VK_DELETE => self.trash_selected(),
            VK_F2 => {
                if let Some(i) = self.focus.filter(|&i| self.sel.get(i) == Some(&true)).or_else(|| self.sel.iter().position(|s| *s)) {
                    self.begin_edit(i);
                }
            }
            VK_ESCAPE => self.select_only(None),
            VK_A if ctrl => {
                let all = vec![true; self.items.len()];
                self.set_sel(all);
            }
            VK_N if ctrl && shift => self.new_folder(None),
            _ => return false,
        }
        self.flush();
        true
    }

    /// The arrows move the selection to the next item that way (columns count from the right).
    fn arrow(&mut self, vk: VIRTUAL_KEY) {
        if self.items.is_empty() {
            return;
        }
        let Some(f) = self.focus.filter(|&f| f < self.cells.len()) else {
            self.select_only(Some(0));
            return;
        };
        let (c, r) = self.cells[f];
        let (dc, dr) = match vk {
            VK_UP => (0, -1),
            VK_DOWN => (0, 1),
            VK_LEFT => (1, 0),
            _ => (-1, 0),
        };
        // The nearest item in that direction (straight ahead first, then off to the sides).
        let best = (0..self.cells.len())
            .filter(|&i| i != f)
            .filter_map(|i| {
                let (ci, ri) = self.cells[i];
                let (along, side) = if dc != 0 { ((ci - c) * dc, (ri - r).abs()) } else { ((ri - r) * dr, (ci - c).abs()) };
                (along > 0).then_some((side * 4 + along, i))
            })
            .min();
        if let Some((_, i)) = best {
            self.select_only(Some(i));
        }
    }

    // ------------------------------------------------------------ actions

    fn open_selected(&mut self) {
        let paths = self.selected_paths();
        if paths.len() > MAX_OPEN {
            log(&format!("desktop: {} items selected, opening the first {MAX_OPEN}", paths.len()));
        }
        for p in paths.iter().take(MAX_OPEN) {
            items::open(p);
        }
    }

    fn trash_selected(&mut self) {
        let files = self.selected_paths();
        if !files.is_empty() {
            shell::file_op(files, None, shell::FileOp::Trash, crate::app::ctrl_hwnd());
        }
    }

    fn new_folder(&mut self, at: Option<Cell>) {
        let Some(p) = items::new_folder() else {
            log("desktop: cannot make a folder");
            return;
        };
        let key = p.to_lowercase();
        if let Some(c) = at.filter(|c| self.grid.contains(*c) && !self.cells.contains(c) && !self.blocked().contains(c)) {
            self.saved.insert(key.clone(), c);
            self.save_positions();
        }
        self.rename_next = Some(key);
        self.rescan();
    }

    fn clean_up(&mut self) {
        self.saved.clear();
        self.unread = false;
        self.layout_and_save(true);
        self.flush();
    }

    // ------------------------------------------------------------ rename

    fn begin_edit(&mut self, i: usize) {
        self.end_edit(true);
        let (Some(sc), Some((x, y, w, h))) = (self.screens.first(), self.edit_place(i)) else { return };
        let s = self.grid.s;
        let name = self.items[i].name.clone();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            // A layered window does not show child windows: there the field is a popup it owns
            // (screen coordinates; `GetParent` still gives the desktop window).
            let (kind, ex) = if self.layered { (WS_POPUP, WS_EX_TOOLWINDOW) } else { (WS_CHILD, WINDOW_EX_STYLE(0)) };
            let style = kind | WS_VISIBLE | WS_BORDER | WINDOW_STYLE((ES_CENTER | ES_MULTILINE | ES_AUTOVSCROLL) as u32);
            let Ok(e) = CreateWindowExW(ex, w!("EDIT"), &HSTRING::from(name.as_str()), style, x, y, w, h, Some(sc.hwnd), None, Some(hinst.into()), None) else { return };
            let font = CreateFontW(-(12.0 * s).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            SendMessageW(e, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowSubclass(e, Some(edit_proc), 1, 0);
            // The name is selected without its extension (as the Finder does).
            let stem = if self.items[i].folder { name.encode_utf16().count() } else { name.rfind('.').filter(|&k| k > 0).map(|k| name[..k].encode_utf16().count()).unwrap_or(name.encode_utf16().count()) };
            SendMessageW(e, crate::ui::widgets::text_field::EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(stem as isize)));
            let _ = SetFocus(Some(e));
            self.edit = Some(Edit { hwnd: e, item: i, font });
        }
        self.mark_item(i);
    }

    /// Where the name field of item `i` goes (x, y, w, h): over its label, in the desktop
    /// window's coordinates, or the screen's for the popup of a layered one.
    fn edit_place(&self, i: usize) -> Option<(i32, i32, i32, i32)> {
        let (sc, s) = (self.screens.first()?, self.grid.s);
        let (_, (lx, ly)) = draw::parts(self.grid.rect(*self.cells.get(i)?), s);
        let (ox, oy) = if self.layered { (0, 0) } else { (sc.mon.left, sc.mon.top) };
        Some((lx as i32 - ox, ly as i32 - oy - (2.0 * s) as i32, ((grid::CELL_W - 8.0) * s) as i32, (36.0 * s) as i32))
    }

    /// The items were laid out again: an open field goes where its item went.
    fn place_edit(&self) {
        let Some((e, (x, y, _, _))) = self.edit.as_ref().and_then(|e| Some((e.hwnd, self.edit_place(e.item)?))) else { return };
        unsafe {
            let _ = SetWindowPos(e, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Close the field; `commit` renames to what was typed.
    fn end_edit(&mut self, commit: bool) {
        let Some(e) = self.edit.take() else { return };
        let typed = unsafe {
            let n = GetWindowTextLengthW(e.hwnd).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(e.hwnd, &mut buf).max(0) as usize;
            String::from_utf16_lossy(&buf[..got])
        };
        unsafe {
            let parent = GetParent(e.hwnd).unwrap_or_default();
            let _ = DestroyWindow(e.hwnd);
            let _ = DeleteObject(e.font.into());
            if !parent.is_invalid() {
                let _ = SetFocus(Some(parent));
            }
        }
        self.mark_item(e.item);
        let Some(it) = self.items.get(e.item).cloned() else { return };
        let typed = typed.replace(['\r', '\n'], "");
        if !commit || typed.trim() == it.name {
            return;
        }
        match items::renamed_path(&it.path, &it.name, &typed) {
            Some(to) => {
                // The new name keeps the place. The old name keeps it too until the next scan
                // (the rename may fail or be refused), and an item already called that keeps its own.
                let to_key = to.to_lowercase();
                if let Some(c) = self.saved.get(&it.key).copied() {
                    if to_key != it.key && !self.saved.contains_key(&to_key) {
                        self.saved.insert(to_key, c);
                        self.save_positions();
                    }
                }
                items::rename(it.path.clone(), to);
            }
            None => log(&format!("desktop: \"{typed}\" is not a file name")),
        }
    }

    /// The windows to the bottom of the window order (right above the shell's desktop window).
    fn sink(&mut self) {
        let raised = std::mem::take(&mut self.raised);
        for s in &self.screens {
            for h in [s.edge, s.hwnd].into_iter().filter(|h| !h.is_invalid()) {
                unsafe {
                    if raised {
                        RAISING.with(|r| r.set(true));
                        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        RAISING.with(|r| r.set(false));
                    }
                    let _ = SetWindowPos(h, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
    }

    /// An Explorer desktop window lies over the primary's window (Show Desktop raised it).
    fn covered(&self) -> bool {
        let Some(sc) = self.screens.first() else { return false };
        let m = sc.mon;
        unsafe {
            let mut h = GetWindow(sc.hwnd, GW_HWNDPREV);
            let mut n = 0;
            while let Ok(x) = h {
                if x.is_invalid() || n > 4000 {
                    break;
                }
                let mut r = RECT::default();
                if !self.owns(x) && IsWindowVisible(x).as_bool() && matches!(sysinfo::class_name(x).as_str(), "Progman" | "WorkerW") && GetWindowRect(x, &mut r).is_ok() && r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom - 1 {
                    return true;
                }
                h = GetWindow(x, GW_HWNDPREV);
                n += 1;
            }
        }
        false
    }

    /// Show Desktop (companion mode: Explorer lays its desktop over the windows): right under
    /// `after` (the lowest widget, or the lowest topmost window that is not ours).
    fn raise(&mut self, after: HWND) {
        if !self.layered || !self.visible || after.is_invalid() {
            return;
        }
        self.raised = true;
        RAISING.with(|r| r.set(true));
        for s in &self.screens {
            unsafe {
                let _ = SetWindowPos(s.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                let _ = SetWindowPos(s.hwnd, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        RAISING.with(|r| r.set(false));
    }

    fn set_front(&mut self, front: bool) {
        if front != self.front {
            self.front = front;
            self.mark_selected();
            self.flush();
        }
    }
}

/// The wallpaper's pixels as a bitmap of `rt`.
fn picture_bitmap(rt: &ID2D1DCRenderTarget, pic: &wall::Picture) -> Option<ID2D1Bitmap> {
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        rt.CreateBitmap(D2D_SIZE_U { width: pic.w as u32, height: pic.h as u32 }, Some(pic.px.as_ptr() as *const _), (pic.w * 4) as u32, &props).ok()
    }
}

/// The edge window: one row of the wallpaper.
fn paint_row(hdc: HDC, row: &[u32]) {
    if row.is_empty() {
        return;
    }
    unsafe {
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: row.len() as i32,
                biHeight: -1,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        SetDIBitsToDevice(hdc, 0, 0, row.len() as u32, 1, 0, 0, 0, 1, row.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
    }
}

// ---------------------------------------------------------------- the app's side

/// Show the desktop on the monitors (shell mode); `mons` empty: close it.
pub fn sync(spec: Spec) {
    if spec.mons.is_empty() {
        close();
        return;
    }
    DESKTOP.with(|c| {
        let Ok(mut c) = c.try_borrow_mut() else { return };
        if c.is_none() {
            match Desktop::new(spec.pal) {
                Ok(d) => *c = Some(d),
                Err(e) => log(&format!("desktop: {e}")),
            }
        }
        if let Some(d) = c.as_mut() {
            d.apply(spec);
        }
    });
}

/// Close everything (companion mode, quitting): windows, watcher, workers' results.
pub fn close() {
    let d = DESKTOP.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take()));
    if let Some(mut d) = d {
        d.end_edit(false);
        d.watcher = None;
        for sc in d.screens.drain(..).chain(d.retired.drain(..)) {
            sc.destroy();
        }
        unsafe {
            let _ = KillTimer(Some(d.msg), WALL_WAIT_TIMER);
            let _ = DestroyWindow(d.msg);
        }
    }
}

/// The desktop is running (shell mode).
pub fn active() -> bool {
    DESKTOP.with(|c| c.try_borrow().map(|d| d.is_some()).unwrap_or(false))
}

/// One of the desktop's windows (for the shell-mode core's fullscreen detection).
#[allow(dead_code)]
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && DESKTOP.with(|c| c.try_borrow().map(|d| d.as_ref().is_some_and(|d| d.owns(h))).unwrap_or(false))
}

/// The primary monitor's desktop window (for `SetShellWindow`). While old windows wait for the
/// new ones' wallpaper it is still the old one: Windows has one shell window, and takes another
/// only once that one is gone (`end_wall_wait`).
pub fn primary_hwnd() -> Option<HWND> {
    DESKTOP.with(|c| c.try_borrow().ok().and_then(|d| d.as_ref().and_then(|d| d.retired.first().or(d.screens.first()).map(|s| s.hwnd))))
}

/// Game mode, `--ui-hide`: hidden (nothing drawn), then back.
pub fn show(on: bool) {
    with(|d| {
        if d.visible != on {
            d.show(on);
        }
    });
}

/// Theme, accent or contrast changed (the selection's colour).
pub fn set_palette(pal: &Palette) {
    with(|d| {
        d.pal = *pal;
        d.mark_selected();
        d.flush();
    });
}

/// The widgets moved, came or went: icons keep out of their rects.
pub fn set_widgets(rects: Vec<RECT>) {
    with(|d| {
        if rects != d.widgets {
            d.widgets = rects;
            d.layout();
            d.flush();
        }
    });
}

/// The wallpaper may have changed (decoded again only if it did).
pub fn wallpaper() {
    with(|d| d.want_wall());
}

/// Back to the bottom of the window order (after the widgets went to the bottom: they stay
/// right above the desktop).
pub fn sink() {
    with(|d| d.sink());
}

/// Show Desktop in companion mode: the desktop goes right under `after` (the lowest widget),
/// above Explorer's raised desktop. `sink` brings it back down.
pub fn raise(after: HWND) {
    with(|d| d.raise(after));
}

/// The front window changed (companion mode, Show Desktop without widgets: the widgets raise
/// the desktop themselves, `desk::layer`). Explorer's desktop in front and laid over our
/// windows: ours go right under the lowest topmost window; an app in front: back down.
pub fn foreground() {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() || crate::ui::desk::owns(fg) {
        return;
    }
    let class = sysinfo::class_name(fg);
    let desktop = sysinfo::is_desktop_class(&class);
    with(|d| {
        if !d.layered || !d.visible {
            return;
        }
        if desktop && !d.raised && !d.owns(fg) && d.covered() {
            if let Some(after) = lowest_topmost(|h| d.owns(h) || crate::ui::desk::owns(h)) {
                d.raise(after);
            }
        } else if !desktop && d.raised && !d.owns(fg) && !own_topmost(fg) {
            // Also our own ordinary windows (Settings, a Properties sheet): the raised layer
            // would sit over them and take their clicks.
            d.sink();
        }
    });
}

/// One of Aroot's own topmost surfaces (menus, Dock, menu bar): the desktop stays raised under
/// them.
fn own_topmost(h: HWND) -> bool {
    sysinfo::window_pid(h) == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } && unsafe { GetWindowLongW(h, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST.0 != 0
}

/// The lowest topmost window that `skip` does not take (the Dock, the menu bar, other apps').
fn lowest_topmost(skip: impl Fn(HWND) -> bool) -> Option<HWND> {
    let mut last = None;
    unsafe {
        let mut h = GetTopWindow(None);
        let mut n = 0;
        while let Ok(x) = h {
            if x.is_invalid() || n > 4000 || GetWindowLongW(x, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0 {
                break;
            }
            if !skip(x) {
                last = Some(x);
            }
            h = GetWindow(x, GW_HWNDNEXT);
            n += 1;
        }
    }
    last
}


/// The paths the right-click menu is about (the selection).
pub fn selection() -> Vec<String> {
    with(|d| d.selected_paths()).unwrap_or_default()
}

/// What the menu asked for.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    Open,
    Trash,
    Info,
    Rename,
    Reveal,
    NewFolder,
    CleanUp,
    /// Get Info on the desktop itself (the Desktop folder).
    DesktopInfo,
}

pub fn act(a: Action) {
    with(|d| {
        match a {
            Action::Open => d.open_selected(),
            Action::Trash => d.trash_selected(),
            Action::Info => items::properties(d.selected_paths().into_iter().take(8).collect()),
            Action::Rename => {
                if let Some(i) = d.focus.filter(|&i| d.sel.get(i) == Some(&true)).or_else(|| d.sel.iter().position(|s| *s)) {
                    d.begin_edit(i);
                }
            }
            Action::Reveal => {
                if let Some(p) = d.selected_paths().first() {
                    items::reveal(p);
                }
            }
            Action::NewFolder => {
                let at = d.menu_cell.take();
                d.new_folder(at);
            }
            Action::CleanUp => d.clean_up(),
            Action::DesktopInfo => {
                if let Some(p) = items::user_desktop() {
                    items::properties(vec![p]);
                }
            }
        }
        d.flush();
    });
}

fn post(what: usize, lp: isize) {
    unsafe {
        let _ = PostMessageW(Some(crate::app::ctrl_hwnd()), WM_APP_DESKTOP, WPARAM(what), LPARAM(lp));
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            // Always the bottom window: activation (a click) must not raise it over the widgets
            // or the apps. Only a move to the bottom changes its place in the order.
            let pos = &mut *(lp.0 as *mut WINDOWPOS);
            if pos.flags & SWP_NOZORDER == SET_WINDOW_POS_FLAGS(0) && pos.hwndInsertAfter != HWND_BOTTOM && !RAISING.with(|r| r.get()) {
                pos.flags |= SWP_NOZORDER;
            }
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => return LRESULT(0),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            with(|d| d.paint(hwnd, hdc));
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_ACTIVATE => {
            // Handled after this call returns (an activation can arrive inside our own calls).
            let _ = PostMessageW(Some(hwnd), WM_DT_ACTIVE, WPARAM((wp.0 & 0xFFFF != 0) as usize), LPARAM(0));
        }
        WM_DT_ACTIVE => {
            let on = wp.0 != 0;
            with(|d| d.set_front(on));
            if on {
                post(DT_FRONT, 0);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (ctrl, shift) = (GetKeyState(VK_CONTROL.0 as i32) < 0, GetKeyState(VK_SHIFT.0 as i32) < 0);
            SetCapture(hwnd);
            with(|d| d.press(cursor(), ctrl, shift));
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            with(|d| d.move_to(cursor()));
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            with(|d| d.release());
            let _ = ReleaseCapture();
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            if lp.0 != hwnd.0 as isize {
                with(|d| d.cancel_press());
            }
            return LRESULT(0);
        }
        WM_LBUTTONDBLCLK => {
            let p = cursor();
            with(|d| {
                if let Some(i) = d.item_at(p.x, p.y) {
                    d.select_only(Some(i));
                    d.open_selected();
                    d.flush();
                }
            });
            return LRESULT(0);
        }
        WM_RBUTTONDOWN => {
            let p = cursor();
            with(|d| {
                d.end_edit(true);
                match d.item_at(p.x, p.y) {
                    Some(i) if !d.sel[i] => d.select_only(Some(i)),
                    Some(_) => {}
                    None => {
                        d.select_only(None);
                        d.menu_cell = Some(d.grid.nearest(p.x, p.y));
                    }
                }
                d.flush();
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let on_items = with(|d| d.sel.iter().any(|s| *s)).unwrap_or(false);
            post(DT_MENU, on_items as isize);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            // (Bit 30: the key was down already.)
            if with(|d| d.key(VIRTUAL_KEY(wp.0 as u16), lp.0 & (1 << 30) != 0)) == Some(true) {
                return LRESULT(0);
            }
        }
        WM_SETTINGCHANGE if wp.0 as u32 == SPI_SETDESKWALLPAPER.0 => {
            // Every top-level window hears it: the primary's window acts.
            if primary_hwnd() == Some(hwnd) {
                wallpaper();
            }
        }
        WM_SYSCOLORCHANGE => {
            if primary_hwnd() == Some(hwnd) {
                wallpaper();
            }
        }
        WM_DT_EDIT_END => {
            with(|d| {
                // (Not the field that was opened since.)
                if d.edit.as_ref().is_some_and(|e| e.hwnd.0 as isize == lp.0) {
                    d.end_edit(wp.0 != 0);
                    d.flush();
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn edge_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_WINDOWPOSCHANGING => {
            let pos = &mut *(lp.0 as *mut WINDOWPOS);
            if pos.flags & SWP_NOZORDER == SET_WINDOW_POS_FLAGS(0) && pos.hwndInsertAfter != HWND_BOTTOM {
                pos.flags |= SWP_NOZORDER;
            }
            return LRESULT(0);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => return LRESULT(0),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            with(|d| d.paint(hwnd, hdc));
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn msg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_DT_ICONS => {
            with(|d| d.take_icons());
            return LRESULT(0);
        }
        WM_DT_SCAN => {
            with(|d| d.take_scan());
            return LRESULT(0);
        }
        WM_DT_WALL => {
            with(|d| d.take_wall());
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == WALL_WAIT_TIMER => {
            with(|d| d.end_wall_wait());
            return LRESULT(0);
        }
        WM_DT_WATCH => {
            with(|d| d.rescan());
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// The rename field: Return renames, Escape gives up, leaving the field renames too (Finder).
unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let parent = GetParent(hwnd).unwrap_or_default();
    match msg {
        WM_KEYDOWN if wp.0 as u16 == VK_RETURN.0 || wp.0 as u16 == VK_ESCAPE.0 => {
            let _ = PostMessageW(Some(parent), WM_DT_EDIT_END, WPARAM((wp.0 as u16 == VK_RETURN.0) as usize), LPARAM(hwnd.0 as isize));
            return LRESULT(0);
        }
        // No newline and no beep for them.
        WM_CHAR if wp.0 == 13 || wp.0 == 27 || wp.0 == 10 => return LRESULT(0),
        WM_KILLFOCUS => {
            let _ = PostMessageW(Some(parent), WM_DT_EDIT_END, WPARAM(1), LPARAM(hwnd.0 as isize));
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_layout_that_cannot_be_read_is_not_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("aroot-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("desktop.txt");
        assert!(super::load_positions(&file).unwrap().is_empty(), "no file yet");
        // (Reading a folder fails, but not with "not found".)
        assert!(super::load_positions(&dir).is_err());
        std::fs::write(&file, b"1\t2\tc:\\d\\a.txt\r\n3\t4\tc:\\d\\\xFF.txt\r\n5\t6\tc:\\d\\b.txt\r\n").unwrap();
        let m = super::load_positions(&file).unwrap();
        assert_eq!((m.get("c:\\d\\a.txt"), m.get("c:\\d\\b.txt")), (Some(&(1, 2)), Some(&(5, 6))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_class_is_the_one_the_desktop_checks_know() {
        let (main, edge) = unsafe { (super::CLASS.to_string().unwrap(), super::EDGE_CLASS.to_string().unwrap()) };
        assert_eq!(main, crate::system::sysinfo::OWN_DESKTOP_CLASS);
        assert_eq!(edge, crate::system::sysinfo::OWN_DESKTOP_EDGE_CLASS);
        assert!(crate::system::sysinfo::is_desktop_class(&main));
        assert!(crate::system::sysinfo::is_desktop_class(&edge));
        assert!(crate::system::sysinfo::is_desktop_class("Progman"));
        assert!(!crate::system::sysinfo::is_desktop_class("Notepad"));
    }
}
