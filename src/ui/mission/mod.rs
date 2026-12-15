//! Mission Control: every window on the display in use, side by side over a dimmed, blurred
//! wallpaper (`mission_hotkey`, default Ctrl+↑; Window > Mission Control; `aroot --mission`).
//! One desktop only: nothing switches virtual desktops (ADR-019).
//!
//! Windows (all hidden until opened, created on first use):
//!  - `bg`: the backdrop, DWM's blurred wallpaper through Windows.UI.Composition (no pixels of
//!    ours, no GPU in our process); a plain solid layer when Composition isn't there;
//!  - `fg`: a per-pixel-alpha layered window: the tint, the "Desktop" label, the selection rim and
//!    the title capsule (software Direct2D, `draw.rs`). The windows are live DWM thumbnails on it;
//!  - `row`: the monitor's last pixel row. No window of ours covers a whole monitor, or the shell
//!    would report a fullscreen app (game mode).
//!
//! Motion: enter 200 ms ease-out (thumbnails travel from the real windows to their slots, the
//! backdrop fades in), exit 170 ms back, then the picked window comes to the front. Reduce Motion:
//! a crossfade in place. Frames run on the app's paced loop (`App::frame` calls `frame`) and only
//! while something moves; nothing runs while it is open and still, or closed.
//!
//! Safety: thumbnails take window handles only (no process is opened); the app hands in the
//! Dock's windows without listed games. Closed at once in game mode; the hotkey is
//! `RegisterHotKey`, unregistered with the others.

use std::cell::RefCell;
use std::time::Instant;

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

mod draw; // the overlay layer (tint, label, rim, title capsule)
mod layout; // where the windows go
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--mission-render)

use layout::Rect;
#[cfg(aroot_dev)]
pub use shots::render_png;

/// `RegisterHotKey` id (on the app's control window, which routes WM_HOTKEY here).
pub const HOTKEY_ID: i32 = 0xA240;
/// To the app's control window: wParam 0 = frames are needed, 1 = open or close (`--mission`).
pub const WM_APP_MISSION: u32 = WM_APP + 120;
/// The macOS shortcut.
pub const DEFAULT_HOTKEY: &str = "ctrl+up";

const CLASS: PCWSTR = w!("arootMission");

// Motion (s), measured on macOS 27 recordings: ≈200 ms in, ≈170 ms out, ease-out, no overshoot.
const ENTER: f32 = 0.20;
const EXIT: f32 = 0.17;

// Geometry (DIP).
const SIDE: f32 = 88.0;
const BOTTOM: f32 = 72.0;
/// Above the Dock: room for the bottom row's title capsule.
const DOCK_GAP: f32 = 48.0;
const GAP_X: f32 = 48.0;
const GAP_Y: f32 = 60.0;
/// Windows 11 frame corner radius (DIP), scaled down with the window.
const WIN_RADIUS: f32 = crate::ui::radii::DWM_WINDOW;
/// Most windows shown.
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

/// Where to open: the monitor, its DPI scale, and the Dock's rect when it sits there.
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

struct Entry {
    hwnd: HWND,
    title: String,
    thumb: isize,
    /// Part of the window shown (its visible frame).
    src: RECT,
    /// The window's frame on screen and its slot, relative to the overlay's top-left (pixels).
    real: Rect,
    slot: Rect,
    radius: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Idle,
    Enter { t0: Instant, from: f32 },
    Shown,
    Exit { t0: Instant, from: f32 },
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
    s: f32,
    fonts: draw::Fonts,
    surf: Surface,
    bg: HWND,
    fg: HWND,
    row: HWND,
    comp: Option<Compositor>,
    visual: Option<(DesktopWindowTarget, SpriteVisual)>,
    entries: Vec<Entry>,
    /// Overlay window (monitor without its last row): screen origin and size.
    ox: i32,
    oy: i32,
    w: i32,
    h: i32,
    phase: Phase,
    /// 0 = windows where they are, 1 = spread out.
    v: f32,
    open: bool,
    hover: Option<usize>,
    pressed: Option<Option<usize>>,
    last_mouse: (i32, i32),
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

/// Shown (opening, open or closing).
pub fn is_open() -> bool {
    with(|m| m.phase != Phase::Idle).unwrap_or(false)
}

/// One of the overlay's windows.
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|m| h == m.bg || h == m.fg || h == m.row).unwrap_or(false)
}

/// Open on `sp` with `wins`; `prev` comes back to the front when it is cancelled, `ctrl` (the
/// app's control window) is asked for frames. false = nothing opened.
pub fn open(g: &Gfx, pal: &Palette, bd: Option<&Backdrop>, sp: Space, wins: Vec<Win>, prev: HWND, ctrl: HWND) -> bool {
    let exists = ST.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true));
    if !exists {
        match unsafe { create(g, pal, bd, sp.s) } {
            Ok(m) => ST.with(|c| *c.borrow_mut() = Some(m)),
            Err(e) => {
                log(&format!("mission control: cannot create the windows: {e}"));
                return false;
            }
        }
    }
    let Some(fg) = with(|m| m.prepare(pal, bd, sp, wins, prev, ctrl)).flatten() else { return false };
    // Outside the borrow: activation sends WM_ACTIVATE back to us.
    unsafe {
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(fg));
    }
    true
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

// ---------------------------------------------------------------- windows

unsafe fn create(g: &Gfx, pal: &Palette, bd: Option<&Backdrop>, s: f32) -> Result<Mission> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    // The backdrop is all Composition content: no redirection bitmap (nothing to paint).
    let bg_ex = base | WS_EX_NOACTIVATE | if bd.is_some() { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) };
    let bg = CreateWindowExW(bg_ex, CLASS, w!("aroot Mission Control backdrop"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    // The layer takes the keyboard (Esc, arrows, Return), so it can be activated.
    let fg = CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("Mission Control"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
    let row = CreateWindowExW(WS_EX_LAYERED | base | WS_EX_NOACTIVATE, CLASS, w!("aroot Mission Control edge"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
    let _ = SetLayeredWindowAttributes(row, COLORREF(0), 0, LWA_ALPHA);
    for h in [bg, fg, row] {
        shell::exclude_from_peek(h);
    }
    let gfx = g.handle();
    let fonts = draw::Fonts::new(&gfx, s)?;
    let surf = Surface::new(&gfx, 1, 1)?;
    Ok(Mission {
        gfx,
        pal: *pal,
        s,
        fonts,
        surf,
        bg,
        fg,
        row,
        comp: bd.map(|b| b.compositor()),
        visual: None,
        entries: Vec::new(),
        ox: 0,
        oy: 0,
        w: 1,
        h: 1,
        phase: Phase::Idle,
        v: 0.0,
        open: false,
        hover: None,
        pressed: None,
        last_mouse: (i32::MIN, i32::MIN),
        end: None,
        prev: HWND::default(),
        ctrl: HWND::default(),
    })
}

/// The blurred wallpaper on `bg` (DWM draws it; the host backdrop if that brush is missing, a
/// solid colour with transparency effects off).
fn backdrop_visual(comp: &Compositor, bg: HWND, w: i32, h: i32) -> Option<(DesktopWindowTarget, SpriteVisual)> {
    let interop: ICompositorDesktopInterop = comp.cast().ok()?;
    let target = unsafe { interop.CreateDesktopWindowTarget(bg, false) }.ok()?;
    let sprite = comp.CreateSpriteVisual().ok()?;
    let brush: CompositionBrush = if crate::ui::backdrop::solid() {
        comp.CreateColorBrushWithColor(windows::UI::Color { A: 0xFF, R: 0x1C, G: 0x1C, B: 0x1E }).ok()?.cast().ok()?
    } else {
        match comp.TryCreateBlurredWallpaperBackdropBrush() {
            Ok(b) => b.cast().ok()?,
            Err(_) => unsafe {
                let on: BOOL = TRUE;
                let _ = DwmSetWindowAttribute(bg, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as *const _, 4);
                comp.CreateHostBackdropBrush().ok()?.cast().ok()?
            },
        }
    };
    sprite.SetBrush(&brush).ok()?;
    sprite.SetSize(Vector2 { X: w as f32, Y: h as f32 }).ok()?;
    sprite.SetOpacity(0.0).ok()?;
    target.SetRoot(&sprite).ok()?;
    Some((target, sprite))
}

/// A window's visible frame on screen (without the invisible resize borders).
fn frame_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32) }.ok()?;
    (r.right - r.left > 8 && r.bottom - r.top > 8).then_some(r)
}

fn to_rect(r: &Rect) -> RECT {
    RECT { left: r.l.round() as i32, top: r.t.round() as i32, right: r.r.round() as i32, bottom: r.b.round() as i32 }
}

/// The slots for windows at `real` (relative to the overlay), on an overlay `w` x `h` at scale
/// `s`, with the Dock's top edge at `dock_top` (relative) when it is there.
fn slots(real: &[Rect], w: f32, h: f32, s: f32, dock_top: Option<f32>) -> (Vec<Rect>, layout::Params) {
    let bottom = match dock_top {
        Some(t) => t - DOCK_GAP * s,
        None => h - BOTTOM * s,
    };
    // Under the "Desktop" label, with some air.
    let top = (draw::STRIP_H + 16.0) * s;
    let p = layout::Params { area: Rect::new(SIDE * s, top, w - SIDE * s, bottom.max(top + 120.0 * s)), gap_x: GAP_X * s, gap_y: GAP_Y * s };
    (layout::layout(real, &p), p)
}

/// Corner radius of a window's slot: the frame's (none when maximized) at the slot's scale.
fn slot_radius(h: HWND, real: &Rect, slot: &Rect, s: f32) -> f32 {
    let maximized = unsafe { IsZoomed(h).as_bool() };
    if maximized {
        return 0.0;
    }
    WIN_RADIUS * s * (slot.w() / real.w().max(1.0)).min(1.0)
}

impl Mission {
    fn reduce() -> bool {
        crate::ui::appearance::reduce_motion()
    }

    fn tint(&self) -> f32 {
        if self.visual.is_some() {
            TINT
        } else {
            TINT_PLAIN
        }
    }

    /// Set everything up and show it (returns the window to activate).
    fn prepare(&mut self, pal: &Palette, bd: Option<&Backdrop>, sp: Space, wins: Vec<Win>, prev: HWND, ctrl: HWND) -> Option<HWND> {
        if self.phase != Phase::Idle {
            return None;
        }
        self.pal = *pal;
        self.prev = prev;
        self.ctrl = ctrl;
        if let Some(b) = bd {
            self.comp = Some(b.compositor());
        }
        if (sp.s - self.s).abs() > 0.001 {
            self.s = sp.s;
            if let Ok(f) = draw::Fonts::new(&self.gfx, sp.s) {
                self.fonts = f;
            }
        }
        let s = self.s;
        let m = sp.mon;
        // The monitor without its last row (`row` covers that).
        self.ox = m.left;
        self.oy = m.top;
        self.w = (m.right - m.left).max(1);
        self.h = (m.bottom - m.top - 1).max(1);

        // The windows on this monitor, front first (`z_sorted`), not minimized.
        let order = crate::ui::dock::z_sorted(&wins.iter().map(|w| w.hwnd).collect::<Vec<_>>());
        let mut picked: Vec<(&Win, RECT)> = Vec::new();
        for h in order {
            let Some(w) = wins.iter().find(|w| w.hwnd == h) else { continue };
            if unsafe { IsIconic(h).as_bool() || !IsWindowVisible(h).as_bool() } {
                continue;
            }
            let Some(fr) = frame_rect(h) else { continue };
            let (cx, cy) = ((fr.left + fr.right) / 2, (fr.top + fr.bottom) / 2);
            if cx < m.left || cx >= m.right || cy < m.top || cy >= m.bottom {
                continue;
            }
            picked.push((w, fr));
            if picked.len() >= MAX_WINDOWS {
                break;
            }
        }
        // Back to front: the frontmost thumbnail is registered last (drawn on top).
        let mut entries: Vec<Entry> = Vec::new();
        for (w, fr) in picked.into_iter().rev() {
            let Ok(t) = (unsafe { DwmRegisterThumbnail(self.fg, w.hwnd) }) else { continue };
            let size = match unsafe { DwmQueryThumbnailSourceSize(t) } {
                Ok(sz) if sz.cx > 4 && sz.cy > 4 => sz,
                _ => {
                    unsafe {
                        let _ = DwmUnregisterThumbnail(t);
                    }
                    continue;
                }
            };
            let real = Rect::new((fr.left - self.ox) as f32, (fr.top - self.oy) as f32, (fr.right - self.ox) as f32, (fr.bottom - self.oy) as f32);
            let mut title = w.title.trim().to_string();
            if title.is_empty() {
                title = w.app.clone();
            }
            entries.push(Entry { hwnd: w.hwnd, title, thumb: t, src: crate::ui::preview::visible_source(w.hwnd, size), real, slot: real, radius: 0.0 });
        }
        let real: Vec<Rect> = entries.iter().map(|e| e.real).collect();
        let dock_top = sp.dock.map(|d| (d.top - self.oy) as f32);
        let (sl, _) = slots(&real, self.w as f32, self.h as f32, s, dock_top);
        for (e, slot) in entries.iter_mut().zip(sl) {
            e.radius = slot_radius(e.hwnd, &e.real, &slot, s);
            e.slot = slot;
        }
        self.entries = entries;
        self.hover = None;
        self.pressed = None;
        self.end = None;
        self.open = true;
        self.v = 0.0;
        self.phase = Phase::Enter { t0: Instant::now(), from: 0.0 };

        // The backdrop and the layer, transparent at first.
        self.visual = None;
        if let Some(c) = &self.comp {
            self.visual = backdrop_visual(c, self.bg, self.w, self.h);
        }
        unsafe {
            if self.visual.is_some() {
                let _ = SetWindowPos(self.bg, Some(HWND_TOPMOST), self.ox, self.oy, self.w, self.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            let _ = SetWindowPos(self.row, Some(HWND_TOPMOST), m.left, m.bottom - 1, self.w, 1, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.render();
        self.apply(0.0);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        log(&format!("mission control: {} windows on {}x{} at {:.2}", self.entries.len(), self.w, self.h + 1, s));
        Some(self.fg)
    }

    /// Draw the layer and push it (at the current backdrop opacity). The selection shows only
    /// while open and at rest.
    fn render(&mut self) {
        let _ = self.surf.resize(self.w, self.h);
        let hot = match (self.phase, self.hover) {
            (Phase::Shown, Some(i)) if self.open => self.entries.get(i).map(|e| draw::Hot { slot: e.slot, radius: e.radius, title: &e.title }),
            _ => None,
        };
        let scene = draw::Scene {
            w: self.w as f32,
            h: self.h as f32,
            s: self.s,
            tint: self.tint(),
            empty: self.entries.is_empty(),
            hot,
            accent: self.pal.accent,
            opacity: 1.0,
            clear: true,
        };
        let rt: &ID2D1RenderTarget = &self.surf.rt;
        unsafe {
            rt.BeginDraw();
            draw::overlay(&self.gfx, rt, &self.fonts, &scene);
            let _ = rt.EndDraw(None, None);
        }
        self.surf.present(self.fg, self.ox, self.oy, (self.v.clamp(0.0, 1.0) * 255.0).round() as u8);
    }

    /// Put the windows and the backdrop at `v` (0 = where the windows are, 1 = spread out).
    fn apply(&mut self, v: f32) {
        self.v = v;
        let reduce = Self::reduce();
        for e in &self.entries {
            let (r, op) = if reduce { (e.slot, v) } else { (e.real.lerp(&e.slot, v), 1.0) };
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: to_rect(&r),
                rcSource: e.src,
                opacity: (op.clamp(0.0, 1.0) * 255.0).round() as u8,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(e.thumb, &props);
            }
        }
        let a = v.clamp(0.0, 1.0);
        if let Some((_, sprite)) = &self.visual {
            let _ = sprite.SetOpacity(a);
        }
        Surface::set_alpha(self.fg, (a * 255.0).round() as u8);
        unsafe {
            let _ = SetLayeredWindowAttributes(self.row, COLORREF(0), (a * self.tint() * 255.0).round() as u8, LWA_ALPHA);
        }
    }

    fn step(&mut self) -> Tick {
        match self.phase {
            Phase::Idle | Phase::Shown => Tick::default(),
            Phase::Enter { t0, from } => {
                let t = t0.elapsed().as_secs_f32() / ENTER;
                if t < 1.0 {
                    self.apply(from + (1.0 - from) * ease_out(t));
                    return Tick { more: true, ..Default::default() };
                }
                self.apply(1.0);
                self.phase = Phase::Shown;
                // The pointer may already rest on a window.
                let mut p = POINT::default();
                if unsafe { GetCursorPos(&mut p) }.is_ok() {
                    self.hover = self.hit(p.x - self.ox, p.y - self.oy);
                }
                self.render();
                Tick::default()
            }
            Phase::Exit { t0, from } => {
                // A close during the enter goes back from where it got to, in less time.
                let t = t0.elapsed().as_secs_f32() / (EXIT * from.clamp(0.4, 1.0));
                if t < 1.0 {
                    self.apply(from * (1.0 - ease_out(t)));
                    return Tick { more: true, ..Default::default() };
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

    /// Start closing. false = it was not open.
    fn begin_close(&mut self, end: End) -> bool {
        if !self.open {
            return false;
        }
        self.open = false;
        self.pressed = None;
        let valid = |h: HWND| !h.is_invalid() && unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() };
        self.end = match end {
            End::Pick(h) => Some(h),
            End::Cancel => Some(self.prev).filter(|&h| valid(h)),
            End::Lost => None,
        };
        // The picked window's thumbnail goes on top of the others for the way back.
        if let End::Pick(h) = end {
            if let Some(e) = self.entries.iter_mut().find(|e| e.hwnd == h) {
                unsafe {
                    let _ = DwmUnregisterThumbnail(e.thumb);
                    if let Ok(t) = DwmRegisterThumbnail(self.fg, h) {
                        e.thumb = t;
                    }
                }
            }
        }
        let from = self.v;
        // Without the rim and the title.
        self.render();
        self.apply(from);
        self.phase = Phase::Exit { t0: Instant::now(), from };
        true
    }

    /// Everything off and given back.
    fn hide(&mut self) {
        for e in self.entries.drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(e.thumb);
            }
        }
        unsafe {
            for h in [self.fg, self.row, self.bg] {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        if let Some((target, _)) = self.visual.take() {
            let _ = target.Close();
        }
        self.surf.release();
        self.phase = Phase::Idle;
        self.open = false;
        self.hover = None;
        self.pressed = None;
        self.v = 0.0;
    }

    /// The window slot under a point of the overlay (with the rim's margin).
    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        let pad = 4.0 * self.s;
        self.entries.iter().position(|e| e.slot.inflate(pad).contains(x as f32, y as f32))
    }

    fn set_hover(&mut self, i: Option<usize>) {
        if i != self.hover {
            self.hover = i;
            if self.phase == Phase::Shown && self.open {
                self.render();
            }
        }
    }

    /// The next window in a direction from the selected one (arrow keys).
    fn neighbour(&self, dx: f32, dy: f32) -> Option<usize> {
        let first = || {
            (0..self.entries.len()).min_by(|&a, &b| {
                let (ra, rb) = (&self.entries[a].slot, &self.entries[b].slot);
                (ra.t + ra.l * 0.25).total_cmp(&(rb.t + rb.l * 0.25))
            })
        };
        let Some(cur) = self.hover else { return first() };
        let c = &self.entries[cur].slot;
        let mut best: Option<(f32, usize)> = None;
        for (i, e) in self.entries.iter().enumerate() {
            if i == cur {
                continue;
            }
            let (ex, ey) = (e.slot.cx() - c.cx(), e.slot.cy() - c.cy());
            let along = ex * dx + ey * dy;
            if along <= 1.0 {
                continue;
            }
            let across = (ex * dy - ey * dx).abs();
            let score = along + across * 2.0;
            if best.is_none_or(|(b, _)| score < b) {
                best = Some((score, i));
            }
        }
        best.map(|(_, i)| i).or(Some(cur))
    }
}

/// Close as `end` and ask the app for frames.
fn finish(end: End) {
    let ctrl = with(|m| m.begin_close(end).then_some(m.ctrl)).flatten();
    if let Some(c) = ctrl {
        unsafe {
            let _ = PostMessageW(Some(c), WM_APP_MISSION, WPARAM(0), LPARAM(0));
        }
    }
}

fn mouse_xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_fg = ST.with(|c| c.try_borrow().map(|g| g.as_ref().is_some_and(|m| m.fg == hwnd)).unwrap_or(false));
    if !is_fg {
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
    }
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // Another window took the focus (a Dock click, a notification): close, and leave
                // the focus where it went.
                finish(End::Lost);
            }
            return LRESULT(0);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_ACTIVATE as isize),
        WM_DPICHANGED => return LRESULT(0),
        WM_SETCURSOR => {
            SetCursor(LoadCursorW(None, IDC_ARROW).ok());
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            let (x, y) = mouse_xy(lp);
            with(|m| {
                if (x, y) != m.last_mouse {
                    m.last_mouse = (x, y);
                    if m.phase == Phase::Shown && m.open {
                        let h = m.hit(x, y);
                        m.set_hover(h);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_xy(lp);
            with(|m| {
                if m.phase == Phase::Shown && m.open {
                    m.pressed = Some(m.hit(x, y));
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_xy(lp);
            let end = with(|m| {
                let p = m.pressed.take()?;
                let now = m.hit(x, y);
                match (p, now) {
                    (Some(a), Some(b)) if a == b => Some(End::Pick(m.entries[a].hwnd)),
                    (None, None) => Some(End::Cancel),
                    _ => None,
                }
            })
            .flatten();
            if let Some(e) = end {
                finish(e);
            }
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let end = with(|m| {
                if !m.open {
                    return None;
                }
                let dir = match vk {
                    VK_ESCAPE => return Some(End::Cancel),
                    VK_RETURN | VK_SPACE => return m.hover.map(|i| End::Pick(m.entries[i].hwnd)),
                    VK_LEFT => (-1.0, 0.0),
                    VK_RIGHT => (1.0, 0.0),
                    VK_UP => (0.0, -1.0),
                    VK_DOWN => (0.0, 1.0),
                    VK_TAB => {
                        let n = m.entries.len();
                        if n > 0 {
                            let back = GetKeyState(VK_SHIFT.0 as i32) < 0;
                            let next = match m.hover {
                                None => 0,
                                Some(i) if back => (i + n - 1) % n,
                                Some(i) => (i + 1) % n,
                            };
                            m.set_hover(Some(next));
                        }
                        return None;
                    }
                    _ => return None,
                };
                if m.phase == Phase::Shown {
                    let n = m.neighbour(dir.0, dir.1);
                    m.set_hover(n);
                }
                None
            })
            .flatten();
            if let Some(e) = end {
                finish(e);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// Windows from the app, as `open` takes them (title read here).
pub fn win(hwnd: HWND, app: &str) -> Win {
    Win { hwnd, title: sysinfo::window_title(hwnd), app: app.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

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
