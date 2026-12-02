//! The tray overflow as a glass strip of icons under the menu bar (the macOS "Ice bar" /
//! Bartender look), instead of a menu: icons keep their real Windows behaviour.
//!
//! - Click = the app's single click, a second click on the same icon within the double-click
//!   time = its double click (most tray apps open their window on that), right click = the
//!   app's own menu, Ctrl+click = show it in the menu bar / take it out.
//! - The hovered icon's name shows in a caption line under the icons.
//! - Non-activating (like the menu bar): apps that open a window on a click get the foreground.
//!   Closes when the foreground changes, on an outside click (50 ms watcher only while open, as
//!   the menus do), after a right click, or with the chevron again.

use std::sync::Arc;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, GetDoubleClickTime, GetKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::GlassHost;
use crate::ui::gfx::*;
use crate::ui::icons::Pixels;

/// Posted to the strip window by its watcher: an outside click happened.
pub const WM_APP_STRIP_WATCH: u32 = WM_APP + 33;
const WATCH_TIMER: usize = 0x5357;

pub struct StripIcon {
    pub id: u64,
    pub px: Arc<Pixels>,
    pub name: String,
    pub pinned: bool,
}

pub enum StripEv {
    None,
    Click(u64, POINT),
    Double(u64, POINT),
    Right(u64, POINT),
    TogglePin(u64),
    More(POINT),
}

pub struct TrayStrip {
    pub bg: HWND,
    pub fg: HWND,
    pub host: GlassHost,
    surf: Surface,
    pub open: bool,
    icons: Vec<StripIcon>,
    bmps: Vec<Option<ID2D1Bitmap>>,
    cells: Vec<D2D_RECT_F>,
    more: D2D_RECT_F,
    hover: Option<usize>,
    hover_more: bool,
    pressed: Option<usize>,
    last_click: Option<(u64, Instant)>,
    sx: i32,
    sy: i32,
    margin: f32,
    w: f32,
    h: f32,
    s: f32,
    fade: Option<Instant>,
    tracking: bool,
    fmt: IDWriteTextFormat,
}

const CELL: f32 = 30.0;
const ICON: f32 = 18.0;
const PAD: f32 = 7.0;
const CAPTION: f32 = 22.0;
const PER_ROW: usize = 10;

impl TrayStrip {
    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> windows::core::Result<TrayStrip> {
        Ok(TrayStrip {
            bg: host.hwnd,
            fg,
            host,
            surf: Surface::new(g, 1, 1)?,
            open: false,
            icons: Vec::new(),
            bmps: Vec::new(),
            cells: Vec::new(),
            more: rf(0.0, 0.0, 0.0, 0.0),
            hover: None,
            hover_more: false,
            pressed: None,
            last_click: None,
            sx: 0,
            sy: 0,
            margin: 0.0,
            w: 0.0,
            h: 0.0,
            s: 1.0,
            fade: None,
            tracking: false,
            fmt: g.text_format(12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
        })
    }

    /// Show under the menu bar with its right edge at `right` (screen), top at `top`.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, icons: Vec<StripIcon>, right: i32, top: i32, mon: RECT, s: f32, visible: bool) {
        let fresh = !self.open;
        self.s = s;
        self.icons = icons;
        self.bmps.clear();
        self.hover = None;
        self.hover_more = false;
        self.pressed = None;
        if let Ok(f) = g.text_format_scaled(11.5 * s, s, DWRITE_FONT_WEIGHT_NORMAL) {
            let _ = unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
            self.fmt = f;
        }
        let n = self.icons.len() + 1; // + the "more" button
        let cols = n.clamp(1, PER_ROW);
        let rows = n.div_ceil(PER_ROW);
        let (cell, pad) = (CELL * s, PAD * s);
        self.w = (cols as f32 * cell + pad * 2.0).max(180.0 * s).ceil();
        self.h = (rows as f32 * cell + pad * 2.0 + CAPTION * s).ceil();
        self.margin = (24.0 * s).ceil();
        // Cells laid out right to left like the menu bar, first row nearest the bar.
        self.cells.clear();
        for i in 0..n {
            let (r, c) = (i / PER_ROW, i % PER_ROW);
            let x1 = self.margin + self.w - pad - c as f32 * cell;
            let y0 = self.margin + pad + r as f32 * cell;
            self.cells.push(rf(x1 - cell, y0, x1, y0 + cell));
        }
        // The last cell (leftmost / lowest) is "more".
        self.more = self.cells.pop().unwrap_or(rf(0.0, 0.0, 0.0, 0.0));
        let x = clampf((right as f32 - self.w).round(), mon.left as f32 + 6.0 * s, mon.right as f32 - self.w - 6.0 * s) as i32;
        self.sx = x - self.margin as i32;
        self.sy = top - self.margin as i32;
        let sw = (self.w + self.margin * 2.0) as i32;
        let sh = (self.h + self.margin * 2.0) as i32;
        let _ = self.surf.resize(sw, sh);
        if !visible {
            return;
        }
        self.host.place(x, top, self.w as i32, self.h as i32, crate::ui::menu::MENU_RADIUS * s, true);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, sw, sh, SWP_NOACTIVATE);
        }
        if fresh {
            self.fade = Some(Instant::now());
            self.host.set_opacity(0.0);
        }
        self.render(g, pal);
        unsafe {
            let _ = ShowWindow(self.bg, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.fg, SW_SHOWNOACTIVATE);
            SetTimer(Some(self.fg), WATCH_TIMER, 50, Some(watch_proc));
        }
        self.open = true;
    }

    pub fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.fade = None;
        self.tracking = false;
        unsafe {
            let _ = KillTimer(Some(self.fg), WATCH_TIMER);
            let _ = ShowWindow(self.fg, SW_HIDE);
            let _ = ShowWindow(self.bg, SW_HIDE);
        }
        self.host.set_opacity(0.0);
        self.surf.release();
    }

    /// One fade-in step (true = still running).
    pub fn fade_step(&mut self) -> bool {
        let Some(t0) = self.fade else { return false };
        if !self.open {
            self.fade = None;
            return false;
        }
        let t = t0.elapsed().as_secs_f32() / 0.12;
        let a = ease_out(t);
        self.host.set_opacity(a);
        Surface::set_alpha(self.fg, (a * 255.0) as u8);
        if t >= 1.0 {
            self.fade = None;
            return false;
        }
        true
    }

    fn alpha(&self) -> f32 {
        self.fade.map(|t0| ease_out(t0.elapsed().as_secs_f32() / 0.12)).unwrap_or(1.0)
    }

    fn cell_at(&self, x: f32, y: f32) -> (Option<usize>, bool) {
        let inside = |r: &D2D_RECT_F| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        (self.cells.iter().position(inside), inside(&self.more))
    }

    /// Screen point at the lower-left of cell `i` (version-4 apps open their menu there).
    fn anchor(&self, r: &D2D_RECT_F) -> POINT {
        POINT { x: self.sx + r.left as i32, y: self.sy + r.bottom as i32 }
    }

    pub fn on_mouse(&mut self, g: &Gfx, pal: &Palette, msg: u32, x: f32, y: f32) -> StripEv {
        const WM_MOUSELEAVE: u32 = 0x02A3;
        if !self.open {
            return StripEv::None;
        }
        let (cell, more) = self.cell_at(x, y);
        match msg {
            WM_MOUSEMOVE => {
                if !self.tracking {
                    self.tracking = true;
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.fg, dwHoverTime: 0 };
                    unsafe {
                        let _ = TrackMouseEvent(&mut t);
                    }
                }
                if cell != self.hover || more != self.hover_more {
                    self.hover = cell;
                    self.hover_more = more;
                    self.render(g, pal);
                }
                StripEv::None
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                if self.hover.is_some() || self.hover_more || self.pressed.is_some() {
                    self.hover = None;
                    self.hover_more = false;
                    self.pressed = None;
                    self.render(g, pal);
                }
                StripEv::None
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                self.pressed = cell;
                self.render(g, pal);
                StripEv::None
            }
            WM_LBUTTONUP => {
                let p = self.pressed.take();
                self.render(g, pal);
                if more {
                    return StripEv::More(self.anchor(&self.more));
                }
                let Some(i) = cell.filter(|c| p == Some(*c)) else { return StripEv::None };
                let id = self.icons[i].id;
                let at = self.anchor(&self.cells[i]);
                if unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0 {
                    return StripEv::TogglePin(id);
                }
                let dbl = unsafe { GetDoubleClickTime() } as u128;
                let double = matches!(self.last_click, Some((last, t)) if last == id && t.elapsed().as_millis() <= dbl);
                if double {
                    self.last_click = None;
                    StripEv::Double(id, at)
                } else {
                    self.last_click = Some((id, Instant::now()));
                    StripEv::Click(id, at)
                }
            }
            WM_RBUTTONUP => {
                let p = self.pressed.take();
                match cell.filter(|c| p == Some(*c)) {
                    Some(i) => StripEv::Right(self.icons[i].id, self.anchor(&self.cells[i])),
                    None => StripEv::None,
                }
            }
            _ => StripEv::None,
        }
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        let s = self.s;
        let m = self.margin;
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        if self.bmps.len() != self.icons.len() {
            self.bmps = self.icons.iter().map(|ic| crate::ui::icons::to_bitmap(&rt, &ic.px)).collect();
        }
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw_glass(g, &rt, rf(m, m, m + self.w, m + self.h), crate::ui::menu::MENU_RADIUS * s, s, pal, pal.menu_glass, true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            let isz = ICON * s;
            for (i, r) in self.cells.iter().enumerate() {
                let hot = self.hover == Some(i);
                let down = self.pressed == Some(i);
                if hot || down {
                    brush.SetColor(&if down { with_a(pal.text, 0.20) } else { with_a(pal.text, 0.10) });
                    rt.FillRoundedRectangle(&rr(r.left + 2.0 * s, r.top + 2.0 * s, r.right - 2.0 * s, r.bottom - 2.0 * s, 7.0 * s), &brush);
                }
                if let Some(Some(b)) = self.bmps.get(i) {
                    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    let lift = if down { 0.5 * s } else { 0.0 };
                    rt.DrawBitmap(b, Some(&rf((cx - isz / 2.0).round(), (cy - isz / 2.0 + lift).round(), (cx + isz / 2.0).round(), (cy + isz / 2.0 + lift).round())), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
                if self.icons.get(i).is_some_and(|ic| ic.pinned) {
                    // A small dot: also in the menu bar.
                    brush.SetColor(&with_a(pal.text, 0.55));
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt((r.left + r.right) / 2.0, r.bottom - 3.0 * s), radiusX: 1.4 * s, radiusY: 1.4 * s }, &brush);
                }
            }
            // "More": pin settings.
            let r = self.more;
            if self.hover_more {
                brush.SetColor(&with_a(pal.text, 0.10));
                rt.FillRoundedRectangle(&rr(r.left + 2.0 * s, r.top + 2.0 * s, r.right - 2.0 * s, r.bottom - 2.0 * s, 7.0 * s), &brush);
            }
            if let Ok(f) = g.icon_format_shared((14.0 * s).round()) {
                brush.SetColor(&pal.text2);
                let v: Vec<u16> = "\u{E712}".encode_utf16().collect();
                rt.DrawText(&v, &f, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            // Caption: the hovered icon's name (or a hint).
            let caption = match (self.hover, self.hover_more) {
                (Some(i), _) => self.icons.get(i).map(|ic| ic.name.clone()).unwrap_or_default(),
                (None, true) => "Choose Menu Bar Icons…".to_string(),
                _ if self.icons.is_empty() => "All icons are in the menu bar".to_string(),
                _ => "Double-click to open".to_string(),
            };
            let caption = fit_text(g, &self.fmt, &caption, self.w - 16.0 * s);
            brush.SetColor(&if self.hover.is_some() { pal.text } else { pal.text2 });
            let v: Vec<u16> = caption.encode_utf16().collect();
            rt.DrawText(&v, &self.fmt, &rf(m + 8.0 * s, m + self.h - CAPTION * s - 3.0 * s, m + self.w - 8.0 * s, m + self.h - 3.0 * s), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            let _ = rt.EndDraw(None, None);
        }
        let a = self.alpha();
        self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
    }

    /// `--menu tray --shot`: render into a PNG without showing.
    pub fn snapshot(&mut self, g: &Gfx, pal: &Palette, path: &std::path::Path) -> (i32, i32) {
        self.fade = None;
        self.render(g, pal);
        let _ = self.surf.save_png(path);
        (self.sx, self.sy)
    }
}

/// Outside click while the strip is open (it never has the focus).
unsafe extern "system" fn watch_proc(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    if !IsWindowVisible(hwnd).as_bool() {
        let _ = KillTimer(Some(hwnd), id);
        return;
    }
    let down = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|k| (GetAsyncKeyState(k.0 as i32) as u16 & 0x8000) != 0);
    if down {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let w = WindowFromPoint(p);
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, Some(&mut pid));
        if pid != windows::Win32::System::Threading::GetCurrentProcessId() {
            let _ = KillTimer(Some(hwnd), id);
            let _ = PostMessageW(Some(hwnd), WM_APP_STRIP_WATCH, WPARAM(0), LPARAM(0));
        }
    }
}
