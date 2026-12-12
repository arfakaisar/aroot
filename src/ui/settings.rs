//! Aroot Settings: a real window instead of Notepad on config.ini (vault: HIG Panels and
//! Controls, "Proposed spec: Aroot Settings window").
//!
//! - A normal top-level window with the Windows caption (close button only), titled with the
//!   current pane, toolbar panes at the top (macOS app settings), grouped rows below.
//! - Every control applies at once: no OK / Apply / Cancel. Sliders preview live while dragging
//!   and save on release.
//! - Software Direct2D like every other aroot surface (no GPU). Created when opened, destroyed
//!   when closed (no idle cost), never shown while a game is in front.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Accent, Config, DockMode, Theme, Tri};
use crate::ui::gfx::*;
use crate::ui::widgets::fx::{self, Fx};
use crate::ui::widgets::{self as wg, segmented, slider};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    General,
    Dock,
    MenuBar,
    Widgets,
    Games,
}

const PANES: [(Pane, &str, &str); 5] = [
    (Pane::General, "General", "\u{E713}"),
    (Pane::Dock, "Dock", "\u{E8A9}"),
    (Pane::MenuBar, "Menu Bar", "\u{E700}"),
    (Pane::Widgets, "Widgets", "\u{ECA5}"),
    (Pane::Games, "Games", "\u{E7FC}"),
];

/// What a control changes. The app applies it (`App::apply_setting`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Theme(u8),
    Accent(u8),
    Glass(f32),
    ReduceMotion(u8),
    Autostart,
    HideTaskbar,
    TrayHost,
    IconSize(f32),
    MagOn,
    Mag(f32),
    DockMode(u8),
    Reveal(f32),
    Minimize(u8),
    Previews,
    /// Icon shape: 0 = original, 1 = uniform (squircle).
    Squircle(u8),
    MenuBar,
    BarSize(u8),
    BarGlass,
    BarMatch,
    BatteryPct,
    /// Desktop widgets: all of them on or off.
    Widgets,
    /// One widget on or off (its index in `DeskKind::ALL`).
    Widget(u8),
    RemoveGame(usize),
    AddGame,
    EditConfig,
    EditWorkflow,
    OpenFolder,
}

#[derive(Clone, Debug)]
enum Kind {
    /// on, enabled
    Switch(bool, bool),
    Seg(Vec<&'static str>, usize),
    /// value 0..1, enabled
    Slider(f32, bool),
    Button(String),
    Chip(String),
}

#[derive(Clone, Debug)]
struct Widget {
    r: D2D_RECT_F,
    kind: Kind,
    /// The action with no value yet (sliders and segments fill it in).
    act: Act,
}

/// A row of a group: label (+ note) on the left, a control on the right.
struct Row {
    label: String,
    note: String,
}

/// What the app gets back from a mouse or key event.
pub enum Outcome {
    None,
    /// `final` = false while a slider is being dragged (live preview), true on release.
    Set(Act, bool),
    /// Another pane was chosen: lay the window out again.
    Pane,
    Close,
}

pub struct Settings {
    pub hwnd: HWND,
    surf: Surface,
    pub pane: Pane,
    s: f32,
    w: f32,
    h: f32,
    /// Content taller than the screen scrolls (wheel); the toolbar stays.
    scroll: f32,
    content_h: f32,
    max_h: f32,
    widgets: Vec<Widget>,
    /// (rect, text, secondary) to draw: labels, notes, headers.
    texts: Vec<(D2D_RECT_F, String, u8)>,
    groups: Vec<D2D_RECT_F>,
    seps: Vec<(f32, f32, f32)>,
    hover: Option<usize>,
    drag: Option<usize>,
    /// Pointer x of the last drag step (the value a drag ends on when its release went elsewhere).
    drag_x: f32,
    /// Keyboard focus (Tab / Shift+Tab): a widget index, drawn as a focus ring.
    focus: Option<usize>,
    /// The control the left button went down on (and the part: a chip's ×). Only a release on
    /// the same control and part acts.
    press: Option<(usize, bool)>,
    /// Space / Return that last pressed a control: (key, its toggle bit then). The same pair
    /// again is the key's auto-repeat, which never presses again.
    held: Option<(u16, bool)>,
    /// WM_MOUSELEAVE requested (TrackMouseEvent).
    tracking: bool,
    /// The pane the widgets were laid out for (indices mean nothing on another pane).
    laid_pane: Option<Pane>,
    pane_hits: Vec<(Pane, D2D_RECT_F)>,
    fmt: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_head: IDWriteTextFormat,
    fmt_seg: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    /// Switch knobs on their springs (the Control Center's switch), by the switch's action.
    fx: Vec<(Act, Fx)>,
    clock: crate::ui::motion::Clock,
}

/// Not in the `windows` crate's WindowsAndMessaging (as in app.rs).
pub use crate::ui::widgets::WM_MOUSELEAVE;

/// A frame of the switch animation: one-shot, re-armed by `paint` while a knob still moves.
const ANIM_TIMER: usize = 0x5345;
const FRAME_MS: u32 = 16;

fn slider_value(r: &D2D_RECT_F, x: f32) -> f32 {
    slider::value_at(r, 0.0, x)
}

/// `ANIM_TIMER` fired: repaint (WM_PAINT draws the next frame).
unsafe extern "system" fn anim_tick(h: HWND, _msg: u32, id: usize, _time: u32) {
    let _ = KillTimer(Some(h), id);
    let _ = InvalidateRect(Some(h), None, false);
}

impl Settings {
    /// Create and show the window on `pane`, centred on `mon`.
    pub fn open(g: &Gfx, pane: Pane, mon: RECT, s: f32, dark: bool) -> windows::core::Result<Settings> {
        let hinst = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? };
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
        let hwnd = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), crate::app::MAIN_CLASS, w!("Aroot Settings"), style, 0, 0, 100, 100, None, None, Some(hinst.into()), None)?
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, crate::app::ROLE_SETTINGS);
            let d: BOOL = dark.into();
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as *const _, 4);
        }
        let st = Settings {
            hwnd,
            surf: Surface::new(g, 1, 1)?,
            pane,
            s,
            w: 640.0 * s,
            h: 400.0 * s,
            scroll: 0.0,
            content_h: 0.0,
            max_h: 800.0 * s,
            widgets: Vec::new(),
            texts: Vec::new(),
            groups: Vec::new(),
            seps: Vec::new(),
            hover: None,
            drag: None,
            drag_x: 0.0,
            focus: None,
            press: None,
            held: None,
            tracking: false,
            laid_pane: None,
            pane_hits: Vec::new(),
            fmt: g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_small: g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_head: g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            fmt_seg: g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            icon: g.icon_format((19.0 * s).round())?,
            fx: Vec::new(),
            clock: crate::ui::motion::Clock::new(),
        };
        unsafe {
            let _ = st.fmt_seg.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = st.fmt_small.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = st.fmt_small.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
        }
        let _ = mon;
        Ok(st)
    }

    /// Lay out the current pane for `cfg`, size the window to it and repaint.
    pub fn refresh(&mut self, g: &Gfx, cfg: &Config, extra: &Extra, mon: RECT, center: bool) {
        self.max_h = ((mon.bottom - mon.top) as f32 - 140.0 * self.s).max(300.0 * self.s);
        self.layout(g, cfg, extra);
        let _ = self.surf.resize(self.w as i32, self.h as i32);
        unsafe {
            let title = PANES.iter().find(|p| p.0 == self.pane).map(|p| p.1).unwrap_or("Settings");
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(title));
            let style = WINDOW_STYLE(GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32);
            let mut r = RECT { left: 0, top: 0, right: self.w as i32, bottom: self.h as i32 };
            let dpi = (96.0 * self.s) as u32;
            let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi);
            let (ww, wh) = (r.right - r.left, r.bottom - r.top);
            if center {
                let x = mon.left + ((mon.right - mon.left) - ww) / 2;
                let y = mon.top + ((mon.bottom - mon.top) - wh) / 3;
                let _ = SetWindowPos(self.hwnd, None, x, y.max(mon.top + 40), ww, wh, SWP_NOZORDER | SWP_NOACTIVATE);
            } else {
                let _ = SetWindowPos(self.hwnd, None, 0, 0, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE);
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn layout(&mut self, g: &Gfx, cfg: &Config, extra: &Extra) {
        let s = self.s;
        if self.laid_pane != Some(self.pane) {
            // Another pane (Ctrl+Tab, the toolbar, the app): nothing may act on the old pane's
            // widget indices (a drag would move the new pane's control `i`).
            self.laid_pane = Some(self.pane);
            self.end_drag();
            self.end_press();
            self.hover = None;
            self.focus = None;
        }
        self.widgets.clear();
        self.texts.clear();
        self.groups.clear();
        self.seps.clear();
        self.pane_hits.clear();
        let w = self.w;
        // Toolbar: pane buttons, centred.
        let bw = 76.0 * s;
        let total = bw * PANES.len() as f32;
        let mut x = (w - total) / 2.0;
        for (p, _, _) in PANES {
            self.pane_hits.push((p, rf(x + 2.0 * s, 8.0 * s, x + bw - 2.0 * s, 62.0 * s)));
            x += bw;
        }
        let mut y = 84.0 * s;
        let left = 28.0 * s;
        let right = w - 28.0 * s;
        let row_h = 44.0 * s;
        let ctl_r = right - 14.0 * s;
        let mut b = Builder { y: &mut y, left, right, row_h, ctl_r, s, st: self };
        match b.st.pane {
            Pane::General => {
                b.group(None);
                let th = match cfg.theme {
                    Theme::Auto => 0,
                    Theme::Light => 1,
                    Theme::Dark => 2,
                };
                b.row(Row { label: "Appearance".into(), note: String::new() }, Kind::Seg(vec!["Auto", "Light", "Dark"], th), Act::Theme(0), 210.0);
                let ac = match cfg.accent {
                    Accent::Auto => 0,
                    Accent::System => 1,
                    Accent::Blue => 2,
                };
                b.row(Row { label: "Accent colour".into(), note: String::new() }, Kind::Seg(vec!["Auto", "Windows", "Blue"], ac), Act::Accent(0), 210.0);
                b.row(Row { label: "Liquid Glass".into(), note: "Clear to Tinted (more contrast)".into() }, Kind::Slider(cfg.glass_tint, true), Act::Glass(0.0), 210.0);
                let rm = match cfg.reduce_motion {
                    Tri::Auto => 0,
                    Tri::On => 1,
                    Tri::Off => 2,
                };
                b.row(Row { label: "Reduce motion".into(), note: "Auto follows Windows animation effects".into() }, Kind::Seg(vec!["Auto", "On", "Off"], rm), Act::ReduceMotion(0), 210.0);
                b.end();
                b.group(None);
                b.row(Row { label: "Open Aroot at login".into(), note: String::new() }, Kind::Switch(extra.autostart, true), Act::Autostart, 0.0);
                b.row(Row { label: "Hide the Windows taskbar".into(), note: "Restored when Aroot quits".into() }, Kind::Switch(cfg.hide_taskbar, true), Act::HideTaskbar, 0.0);
                // Only possible while the taskbar is hidden (and the menu bar shows): dimmed otherwise.
                b.row(
                    Row { label: "Tray icons in the menu bar".into(), note: "Needs the taskbar hidden".into() },
                    Kind::Switch(cfg.tray_host, cfg.hide_taskbar && cfg.menubar),
                    Act::TrayHost,
                    0.0,
                );
                b.end();
                b.group(Some("Advanced"));
                b.row(
                    Row { label: "Workflow settings".into(), note: "Projects, dates, Quick Capture".into() },
                    Kind::Button("Edit…".into()),
                    Act::EditWorkflow,
                    0.0,
                );
                b.row(Row { label: "All Aroot settings".into(), note: "config.ini, for keys not shown here".into() }, Kind::Button("Edit…".into()), Act::EditConfig, 0.0);
                b.row(Row { label: "Settings folder".into(), note: "Logs and config files".into() }, Kind::Button("Show…".into()), Act::OpenFolder, 0.0);
                b.end();
            }
            Pane::Dock => {
                b.group(None);
                let size = ((cfg.icon_size - 32.0) / (96.0 - 32.0)).clamp(0.0, 1.0);
                b.row(Row { label: "Size".into(), note: String::new() }, Kind::Slider(size, true), Act::IconSize(0.0), 220.0);
                let mag_on = cfg.magnification > 1.01;
                b.row(Row { label: "Magnification".into(), note: String::new() }, Kind::Switch(mag_on, true), Act::MagOn, 0.0);
                let mag = ((cfg.magnification - 1.2) / (2.5 - 1.2)).clamp(0.0, 1.0);
                b.row(Row { label: "Magnified size".into(), note: String::new() }, Kind::Slider(mag, mag_on), Act::Mag(0.0), 220.0);
                b.end();
                b.group(None);
                let mode = match cfg.dock_mode {
                    DockMode::Smart => 0,
                    DockMode::Always => 1,
                    DockMode::AutoHide => 2,
                };
                // The choices say what they do (the same words as the Dock menus): no note needed,
                // and the wide control leaves the label column no room for one.
                b.row(
                    Row { label: "Automatically hide".into(), note: String::new() },
                    Kind::Seg(vec!["When Windows Overlap", "Never", "Always"], mode),
                    Act::DockMode(0),
                    400.0,
                );
                let rv = (cfg.reveal_delay_ms as f32 / 2000.0).clamp(0.0, 1.0);
                b.row(Row { label: "Reveal delay".into(), note: format!("{} ms", cfg.reveal_delay_ms) }, Kind::Slider(rv, cfg.dock_mode != DockMode::Always), Act::Reveal(0.0), 220.0);
                b.end();
                b.group(None);
                b.row(
                    Row { label: "Minimize using".into(), note: String::new() },
                    Kind::Seg(vec!["Genie Effect", "Scale Effect"], if cfg.genie { 0 } else { 1 }),
                    Act::Minimize(0),
                    220.0,
                );
                b.row(Row { label: "Window previews".into(), note: String::new() }, Kind::Switch(cfg.window_previews, true), Act::Previews, 0.0);
                b.row(
                    Row { label: "Icon shape".into(), note: "Uniform fits square icons into one shape".into() },
                    Kind::Seg(vec!["Original", "Uniform"], cfg.squircle_icons as usize),
                    Act::Squircle(0),
                    170.0,
                );
                b.end();
                b.footnote("Keep or remove apps from the Dock itself: drag them, or use Options in an icon's menu.");
            }
            Pane::MenuBar => {
                b.group(None);
                b.row(Row { label: "Show the menu bar".into(), note: "Aroot restarts to apply this".into() }, Kind::Switch(cfg.menubar, true), Act::MenuBar, 0.0);
                let sz = if cfg.menubar_height < 23.0 {
                    0
                } else if cfg.menubar_height < 26.5 {
                    1
                } else {
                    2
                };
                b.row(Row { label: "Size".into(), note: String::new() }, Kind::Seg(vec!["Small", "Medium", "Large"], sz), Act::BarSize(0), 210.0);
                b.row(Row { label: "Glass background".into(), note: String::new() }, Kind::Switch(cfg.menubar_glass, true), Act::BarGlass, 0.0);
                b.row(Row { label: "Blend with full-size windows".into(), note: "Joins maximized or snapped windows that match Dark or Light mode".into() }, Kind::Switch(cfg.menubar_match, true), Act::BarMatch, 0.0);
                b.row(Row { label: "Show battery percentage".into(), note: String::new() }, Kind::Switch(cfg.battery_percent, true), Act::BatteryPct, 0.0);
                b.end();
                b.footnote("Tray icons: choose which show in the menu bar from the ⌄ menu next to them.");
            }
            Pane::Widgets => {
                b.group(None);
                b.row(Row { label: "Show widgets on the desktop".into(), note: "Full colour on the desktop, dimmed behind apps".into() }, Kind::Switch(cfg.widgets, true), Act::Widgets, 0.0);
                b.end();
                b.group(Some("Widgets"));
                for (k, kind) in crate::config::DeskKind::ALL.iter().enumerate() {
                    let note = match kind {
                        crate::config::DeskKind::Clock => "The time on an analog face",
                        crate::config::DeskKind::Calendar => "Today and the next dates",
                        crate::config::DeskKind::Month => "This month at a glance",
                        crate::config::DeskKind::Batteries => "This PC's battery level",
                    };
                    let on = cfg.widget_items.iter().any(|w| w.kind == *kind);
                    b.row(Row { label: kind.title().into(), note: note.into() }, Kind::Switch(on, cfg.widgets), Act::Widget(k as u8), 0.0);
                }
                b.end();
                b.footnote("Widgets come in the small size. Drag one to move it: it lands on a grid. Right-click one to remove it.");
            }
            Pane::Games => {
                // Efficiency mode and the frame-rate cap stay config.ini keys (eco_mode, max_fps).
                b.group(Some("Games"));
                b.chips(&cfg.games, g);
                b.end();
                b.footnote("While one of these is in front, Aroot hides completely and never opens the process. Other full-screen games are detected on their own.");
            }
        }
        let bottom = *b.y + 24.0 * s;
        // A removed game chip: the focus stays in place (on the next chip; see `on_key`).
        self.focus = self.focus.map(|i| i.min(self.widgets.len().saturating_sub(1))).filter(|_| !self.widgets.is_empty());
        if self.press.is_some_and(|(i, _)| i >= self.widgets.len()) {
            self.end_press();
        }
        self.content_h = bottom.max(240.0 * s).ceil();
        self.h = self.content_h.min(self.max_h).floor();
        self.scroll = self.scroll.clamp(0.0, (self.content_h - self.h).max(0.0));
    }

    /// Advance the switch springs (new switches start at rest). true = a knob still moves.
    fn step_fx(&mut self) -> bool {
        let dt = self.clock.dt();
        let curves = fx::Curves::now();
        let mut moving = false;
        let mut next = Vec::with_capacity(self.fx.len());
        for (i, w) in self.widgets.iter().enumerate() {
            let Kind::Switch(on, _) = w.kind else { continue };
            let t = fx::Target { on: on as u8 as f32, press: self.press.is_some_and(|(p, _)| p == i) as u8 as f32, ..Default::default() };
            let mut f = self.fx.iter().find(|(a, _)| *a == w.act).map(|(_, f)| *f).unwrap_or_else(|| Fx::rest(&t));
            moving |= f.step(&t, &curves, dt);
            next.push((w.act, f));
        }
        self.fx = next;
        moving
    }

    pub fn paint(&mut self, g: &Gfx, pal: &Palette) {
        if self.step_fx() {
            unsafe {
                SetTimer(Some(self.hwnd), ANIM_TIMER, FRAME_MS, Some(anim_tick));
            }
        } else {
            self.clock.reset();
        }
        let s = self.s;
        let dark = pal.dark;
        let bg = if dark { col(0.118, 0.118, 0.125, 1.0) } else { col(0.925, 0.925, 0.935, 1.0) };
        let group = if dark { col(1.0, 1.0, 1.0, 0.055) } else { col(1.0, 1.0, 1.0, 1.0) };
        let line = if dark { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.08) };
        let control = if dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.07) };
        let raised = if dark { col(0.42, 0.42, 0.44, 1.0) } else { col(1.0, 1.0, 1.0, 1.0) };
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&bg));
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            // Toolbar.
            for (i, (p, label, glyph)) in PANES.iter().enumerate() {
                let r = self.pane_hits[i].1;
                let sel = *p == self.pane;
                if sel {
                    brush.SetColor(&control);
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 8.0 * s), &brush);
                }
                brush.SetColor(&if sel { pal.accent } else { pal.text2 });
                let v: Vec<u16> = glyph.encode_utf16().collect();
                rt.DrawText(&v, &self.icon, &rf(r.left, r.top + 4.0 * s, r.right, r.top + 30.0 * s), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                brush.SetColor(&if sel { pal.text } else { pal.text2 });
                let v: Vec<u16> = label.encode_utf16().collect();
                rt.DrawText(&v, &self.fmt_seg, &rf(r.left, r.top + 32.0 * s, r.right, r.bottom - 4.0 * s), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            brush.SetColor(&line);
            rt.FillRectangle(&rf(0.0, 70.0 * s, self.w, 70.0 * s + s.max(1.0)), &brush);
            // Content scrolls under the toolbar.
            rt.PushAxisAlignedClip(&rf(0.0, 71.0 * s, self.w, self.h), D2D1_ANTIALIAS_MODE_ALIASED);
            rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, -self.scroll));
            // Groups.
            for gr in &self.groups {
                brush.SetColor(&group);
                rt.FillRoundedRectangle(&rr(gr.left, gr.top, gr.right, gr.bottom, 10.0 * s), &brush);
                if !dark {
                    brush.SetColor(&col(0.0, 0.0, 0.0, 0.06));
                    rt.DrawRoundedRectangle(&rr(gr.left + 0.5, gr.top + 0.5, gr.right - 0.5, gr.bottom - 0.5, 10.0 * s), &brush, 1.0, None);
                }
            }
            for (x0, x1, y) in &self.seps {
                brush.SetColor(&line);
                rt.FillRectangle(&rf(*x0, *y, *x1, *y + s.max(1.0)), &brush);
            }
            for (r, t, kind) in &self.texts {
                let (f, c) = match kind {
                    0 => (&self.fmt, pal.text),
                    1 => (&self.fmt_small, pal.text2),
                    _ => (&self.fmt_head, pal.text2),
                };
                brush.SetColor(&c);
                let v: Vec<u16> = t.encode_utf16().collect();
                rt.DrawText(&v, f, r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            // Controls.
            for (i, w) in self.widgets.iter().enumerate() {
                let r = w.r;
                let hot = self.hover == Some(i) || self.drag == Some(i);
                match &w.kind {
                    Kind::Switch(on, en) => {
                        // The Control Center's switch: the knob springs across; held, it lifts
                        // into glass. Disabled: faded, ignores clicks (HIG).
                        let f = self.fx.iter().find(|(a, _)| *a == w.act).map(|(_, f)| *f);
                        let st = wg::switch::State { on: f.map(|f| f.on).unwrap_or(*on as u8 as f32), press: f.map(|f| f.press).unwrap_or(0.0), pending: false, enabled: *en };
                        wg::switch::draw(&rt, &brush, &r, st, pal, s);
                    }
                    Kind::Seg(labels, sel) => {
                        let label = |l: &str, lr: &D2D_RECT_F| {
                            brush.SetColor(&pal.text);
                            let v: Vec<u16> = l.encode_utf16().collect();
                            rt.DrawText(&v, &self.fmt_seg, lr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                        };
                        segmented::draw_inset(&rt, &brush, &r, labels, *sel, (control, raised, line), &label, s);
                    }
                    Kind::Slider(v, en) => slider::draw_inline(&rt, &brush, &r, *v, *en, control, pal, s),
                    Kind::Button(t) => {
                        brush.SetColor(&if hot { with_a(control, control.a * 1.8) } else { control });
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 6.0 * s), &brush);
                        brush.SetColor(&pal.text);
                        let v: Vec<u16> = t.encode_utf16().collect();
                        rt.DrawText(&v, &self.fmt_seg, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                    Kind::Chip(t) => {
                        let h = r.bottom - r.top;
                        let add = w.act == Act::AddGame;
                        brush.SetColor(&if add { with_a(pal.accent, 0.18) } else if hot { with_a(control, control.a * 1.8) } else { control });
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), &brush);
                        brush.SetColor(&if add { pal.accent } else { pal.text });
                        let v: Vec<u16> = t.encode_utf16().collect();
                        let tr = if add { r } else { rf(r.left, r.top, r.right - 16.0 * s, r.bottom) };
                        rt.DrawText(&v, &self.fmt_seg, &tr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                        if !add {
                            // × remove glyph
                            brush.SetColor(&if hot { pal.text } else { pal.text2 });
                            let (cx, cy, k) = (r.right - 13.0 * s, (r.top + r.bottom) / 2.0, 3.2 * s);
                            rt.DrawLine(pt(cx - k, cy - k), pt(cx + k, cy + k), &brush, 1.3 * s, &g.round);
                            rt.DrawLine(pt(cx - k, cy + k), pt(cx + k, cy - k), &brush, 1.3 * s, &g.round);
                        }
                    }
                }
            }
            // Keyboard focus ring (after Tab), following the control's shape.
            if let Some(w) = self.focus.and_then(|i| self.widgets.get(i)) {
                let r = w.r;
                let h = r.bottom - r.top;
                let (r, rad) = match &w.kind {
                    Kind::Switch(..) => (r, wg::switch::radius(&r)),
                    Kind::Chip(_) => (r, h / 2.0),
                    Kind::Seg(..) => (r, segmented::INSET_RADIUS * s),
                    Kind::Button(_) => (r, 6.0 * s),
                    Kind::Slider(v, _) => {
                        let k = slider::inline_knob(&r, *v, s);
                        (k, (k.bottom - k.top) / 2.0)
                    }
                };
                wg::focus_ring(&rt, &brush, &r, rad, pal, s);
            }
            rt.SetTransform(&windows_numerics::Matrix3x2::identity());
            rt.PopAxisAlignedClip();
            if self.content_h > self.h + 0.5 {
                // Overlay scroll indicator (macOS style, thin).
                let track = self.h - 71.0 * s - 8.0 * s;
                let len = (track * self.h / self.content_h).max(30.0 * s);
                let pos = 71.0 * s + 4.0 * s + (track - len) * (self.scroll / (self.content_h - self.h));
                brush.SetColor(&with_a(pal.text, 0.25));
                rt.FillRoundedRectangle(&rr(self.w - 8.0 * s, pos, self.w - 4.0 * s, pos + len, 2.0 * s), &brush);
            }
            let _ = rt.EndDraw(None, None);
        }
    }

    /// Mouse wheel: scroll a pane taller than the screen.
    pub fn on_wheel(&mut self, delta: i16) {
        let max = (self.content_h - self.h).max(0.0);
        let n = (self.scroll - delta as f32 / 120.0 * 60.0 * self.s).clamp(0.0, max);
        if (n - self.scroll).abs() > 0.1 {
            self.scroll = n;
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// Window y -> content y (below the toolbar the content is scrolled).
    fn cy(&self, y: f32) -> f32 {
        if y > 71.0 * self.s {
            y + self.scroll
        } else {
            -1.0
        }
    }

    #[cfg(aroot_dev)]
    /// `aroot --menu settings<N> --shot`: draw the pane into a PNG without showing the window.
    pub fn snapshot(&mut self, g: &Gfx, pal: &Palette, path: &std::path::Path) {
        self.paint(g, pal);
        if let Err(e) = self.surf.save_png(path) {
            crate::util::log(&format!("settings snapshot failed: {e}"));
        }
    }

    /// WM_PAINT: copy the rendered surface to the window.
    pub fn on_paint(&mut self, g: &Gfx, pal: &Palette) {
        self.paint(g, pal);
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            self.surf.blit(hdc);
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let y = self.cy(y);
        self.widgets.iter().position(|w| {
            let m = if matches!(w.kind, Kind::Slider(..)) { 10.0 * self.s } else { 2.0 * self.s };
            x >= w.r.left - m && x <= w.r.right + m && y >= w.r.top - m && y <= w.r.bottom + m
        })
    }

    fn value_act(&self, i: usize, x: f32) -> Option<Act> {
        let w = self.widgets.get(i)?;
        Some(match (&w.kind, w.act) {
            (Kind::Slider(_, false), _) | (Kind::Switch(_, false), _) => return None,
            (Kind::Slider(..), Act::Glass(_)) => Act::Glass(slider_value(&w.r, x)),
            (Kind::Slider(..), Act::IconSize(_)) => Act::IconSize(32.0 + slider_value(&w.r, x) * 64.0),
            (Kind::Slider(..), Act::Mag(_)) => Act::Mag(1.2 + slider_value(&w.r, x) * 1.3),
            (Kind::Slider(..), Act::Reveal(_)) => Act::Reveal((slider_value(&w.r, x) * 2000.0 / 50.0).round() * 50.0),
            (Kind::Seg(labels, _), a) => {
                let k = segmented::segment_at(&w.r, labels.len(), x) as u8;
                match a {
                    Act::Theme(_) => Act::Theme(k),
                    Act::Accent(_) => Act::Accent(k),
                    Act::ReduceMotion(_) => Act::ReduceMotion(k),
                    Act::DockMode(_) => Act::DockMode(k),
                    Act::Minimize(_) => Act::Minimize(k),
                    Act::BarSize(_) => Act::BarSize(k),
                    Act::Squircle(_) => Act::Squircle(k),
                    other => other,
                }
            }
            (_, a) => a,
        })
    }

    /// End a slider drag: let go of the capture (only our own) and give the value at the last
    /// pointer position, to apply as a release.
    fn end_drag(&mut self) -> Option<Act> {
        let i = self.drag.take()?;
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        self.value_act(i, self.drag_x)
    }

    /// Forget the pressed control (and let go of our capture).
    fn end_press(&mut self) {
        if self.press.take().is_some() {
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
                // A held switch knob springs back.
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    /// A chip's × (remove) area: the right end, where the glyph is drawn.
    fn on_close_mark(&self, i: usize, x: f32) -> bool {
        self.widgets.get(i).is_some_and(|w| matches!(w.act, Act::RemoveGame(_)) && x >= w.r.right - 26.0 * self.s)
    }

    /// WM_CAPTURECHANGED: another window took the mouse mid-drag. The drag ends where it was,
    /// saved like a release. A pressed control is let go without acting.
    pub fn capture_lost(&mut self) -> Outcome {
        if self.press.take().is_some() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
        match self.end_drag() {
            Some(a) => Outcome::Set(a, true),
            None => Outcome::None,
        }
    }

    /// WM_MOUSELEAVE: the pointer left the window, so nothing is hovered.
    pub fn mouse_left(&mut self) {
        self.tracking = false;
        if self.hover.take().is_some() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    pub fn on_mouse(&mut self, msg: u32, x: f32, y: f32) -> Outcome {
        match msg {
            WM_MOUSELEAVE => {
                self.mouse_left();
                Outcome::None
            }
            WM_MOUSEMOVE => {
                if let Some(i) = self.drag {
                    // The button came up where we did not see it (Alt+Tab, capture lost): the
                    // drag ends on its last value instead of following the hover.
                    if unsafe { GetKeyState(VK_LBUTTON.0 as i32) } >= 0 {
                        return self.capture_lost();
                    }
                    self.drag_x = x;
                    if let Some(a) = self.value_act(i, x) {
                        return Outcome::Set(a, false);
                    }
                    return Outcome::None;
                }
                if !self.tracking {
                    self.tracking = wg::track_leave(self.hwnd);
                }
                let h = self.hit(x, y);
                if h != self.hover {
                    self.hover = h;
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                }
                Outcome::None
            }
            WM_LBUTTONDOWN => {
                // The focus ring shows only after keyboard use.
                if self.focus.take().is_some() {
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                }
                for (p, r) in &self.pane_hits {
                    if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                        if *p != self.pane {
                            self.pane = *p;
                            return Outcome::Pane;
                        }
                        return Outcome::None;
                    }
                }
                self.held = None;
                self.end_press();
                if let Some(i) = self.hit(x, y) {
                    if self.widgets.get(i).is_some_and(|w| matches!(w.kind, Kind::Slider(_, true))) {
                        self.drag = Some(i);
                        self.drag_x = x;
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        if let Some(a) = self.value_act(i, x) {
                            return Outcome::Set(a, false);
                        }
                    } else if self.widgets.get(i).is_some_and(|w| !matches!(w.kind, Kind::Slider(..))) {
                        // Acts on release over the same control (and part), like a button.
                        self.press = Some((i, self.on_close_mark(i, x)));
                        unsafe {
                            SetCapture(self.hwnd);
                            // A switch knob stretches while held (Control Center switch).
                            if matches!(self.widgets[i].kind, Kind::Switch(..)) {
                                let _ = InvalidateRect(Some(self.hwnd), None, false);
                            }
                        }
                    }
                }
                Outcome::None
            }
            WM_LBUTTONUP => {
                if self.drag.is_some() {
                    self.drag_x = x;
                    return self.capture_lost();
                }
                // Taken before the capture goes (its WM_CAPTURECHANGED clears it).
                let press = self.press;
                self.end_press();
                let Some((i, mark)) = press else { return Outcome::None };
                if self.hit(x, y) != Some(i) || self.on_close_mark(i, x) != mark {
                    return Outcome::None;
                }
                if matches!(self.widgets[i].act, Act::RemoveGame(_)) && !mark {
                    // A game chip's body selects it (Delete then removes it); only its × removes.
                    self.focus = Some(i);
                    unsafe {
                        let _ = InvalidateRect(Some(self.hwnd), None, false);
                    }
                    return Outcome::None;
                }
                match self.value_act(i, x) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            _ => Outcome::None,
        }
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab switch panes; Esc and Ctrl+W close. Tab / Shift+Tab move the
    /// focus ring over the controls; Space / Return press a switch, button or the Add chip
    /// (never again from a held key's auto-repeat); Delete / Backspace remove the focused game
    /// chip; Left / Right step a slider (1/16) or a segmented control.
    pub fn on_key(&mut self, vk: u16, ctrl: bool, shift: bool) -> Outcome {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let vk = VIRTUAL_KEY(vk);
        if vk == VK_ESCAPE || (ctrl && vk == VIRTUAL_KEY(b'W' as u16)) {
            return Outcome::Close;
        }
        if ctrl && vk == VK_TAB {
            // A drag in progress ends here, saved, on the pane it belongs to (the refresh after
            // Set lays out the new pane).
            let fin = self.end_drag();
            let i = PANES.iter().position(|p| p.0 == self.pane).unwrap_or(0) as i32;
            let n = PANES.len() as i32;
            self.pane = PANES[(i + if shift { -1 } else { 1 }).rem_euclid(n) as usize].0;
            return match fin {
                Some(a) => Outcome::Set(a, true),
                None => Outcome::Pane,
            };
        }
        if ctrl || self.drag.is_some() {
            return Outcome::None;
        }
        if vk == VK_TAB {
            self.held = None;
            self.move_focus(shift);
            return Outcome::None;
        }
        if self.press.is_some() {
            return Outcome::None;
        }
        let Some(i) = self.focus else { return Outcome::None };
        let Some(w) = self.widgets.get(i) else { return Outcome::None };
        let r = w.r;
        let game = matches!(w.act, Act::RemoveGame(_));
        let a = match (&w.kind, vk) {
            (Kind::Switch(..) | Kind::Button(_) | Kind::Chip(_), VK_SPACE | VK_RETURN) if !game => {
                // The toggle bit flips on every real press, not on auto-repeat.
                let t = unsafe { GetKeyState(vk.0 as i32) } & 1 != 0;
                if self.held == Some((vk.0, t)) {
                    return Outcome::None;
                }
                self.held = Some((vk.0, t));
                self.value_act(i, r.left)
            }
            (Kind::Chip(_), VK_DELETE | VK_BACK) if game => {
                // The next chip takes the focus; after the last one, the one before it.
                let last = !self.widgets.get(i + 1).is_some_and(|w| matches!(w.act, Act::RemoveGame(_)));
                if last && i > 0 && self.widgets.get(i - 1).is_some_and(|w| matches!(w.act, Act::RemoveGame(_))) {
                    self.focus = Some(i - 1);
                }
                self.value_act(i, r.left)
            }
            (Kind::Slider(v, true), VK_LEFT | VK_RIGHT) => {
                let Some(nv) = slider::stepped(*v, if vk == VK_LEFT { -1.0 } else { 1.0 }) else { return Outcome::None };
                self.value_act(i, slider::knob_x(&r, 0.0, nv))
            }
            (Kind::Seg(labels, sel), VK_LEFT | VK_RIGHT) => {
                let n = labels.len();
                let Some(k) = segmented::step(*sel, n, if vk == VK_LEFT { -1 } else { 1 }) else { return Outcome::None };
                self.value_act(i, segmented::segment_center(&r, n, k))
            }
            _ => None,
        };
        match a {
            Some(a) => Outcome::Set(a, true),
            None => Outcome::None,
        }
    }

    /// Tab / Shift+Tab: the next (previous) enabled control gets the focus ring, scrolled into view.
    fn move_focus(&mut self, back: bool) {
        let usable: Vec<usize> = (0..self.widgets.len()).filter(|&i| !matches!(self.widgets[i].kind, Kind::Switch(_, false) | Kind::Slider(_, false))).collect();
        if usable.is_empty() {
            return;
        }
        let cur = self.focus.and_then(|f| usable.iter().position(|&i| i == f));
        let n = usable.len() as i32;
        let k = match cur {
            Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
            None if back => n - 1,
            None => 0,
        };
        let i = usable[k as usize];
        self.focus = Some(i);
        let s = self.s;
        let r = self.widgets[i].r;
        let (top, bottom) = (r.top - 10.0 * s, r.bottom + 10.0 * s);
        let max = (self.content_h - self.h).max(0.0);
        if top < self.scroll + 71.0 * s {
            self.scroll = (top - 71.0 * s).clamp(0.0, max);
        } else if bottom > self.scroll + self.h {
            self.scroll = (bottom - self.h).clamp(0.0, max);
        }
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// Screen point under a chip (for the "Add Running App…" menu).
    pub fn add_chip_screen(&self) -> Option<POINT> {
        let w = self.widgets.iter().find(|w| w.act == Act::AddGame)?;
        let mut p = POINT { x: w.r.left as i32, y: (w.r.bottom - self.scroll) as i32 + 4 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        Some(p)
    }

    pub fn close(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Values that don't live in Config.
pub struct Extra {
    pub autostart: bool,
}

/// Row-by-row layout helper.
struct Builder<'a> {
    y: &'a mut f32,
    left: f32,
    right: f32,
    row_h: f32,
    ctl_r: f32,
    s: f32,
    st: &'a mut Settings,
}

impl Builder<'_> {
    fn group(&mut self, header: Option<&str>) {
        if let Some(h) = header {
            let s = self.s;
            self.st.texts.push((rf(self.left + 4.0 * s, *self.y, self.right, *self.y + 18.0 * s), h.to_uppercase(), 2));
            *self.y += 20.0 * self.s;
        }
        self.st.groups.push(rf(self.left, *self.y, self.right, *self.y));
    }

    fn end(&mut self) {
        if let Some(g) = self.st.groups.last_mut() {
            g.bottom = *self.y;
        }
        // The separator under the last row belongs to no one.
        if let Some(sep) = self.st.seps.last() {
            if (sep.2 - (*self.y - self.s.max(1.0))).abs() < 2.0 {
                self.st.seps.pop();
            }
        }
        *self.y += 18.0 * self.s;
    }

    fn row(&mut self, row: Row, kind: Kind, act: Act, width: f32) {
        let s = self.s;
        let h = if row.note.is_empty() { self.row_h } else { self.row_h + 8.0 * s };
        let top = *self.y;
        let lx = self.left + 14.0 * s;
        let cy = top + h / 2.0;
        let r = match &kind {
            Kind::Switch(..) => rf(self.ctl_r - 38.0 * s, cy - 11.0 * s, self.ctl_r, cy + 11.0 * s),
            Kind::Seg(..) => rf(self.ctl_r - width * s, cy - 12.0 * s, self.ctl_r, cy + 12.0 * s),
            Kind::Slider(..) => rf(self.ctl_r - width * s, cy - 10.0 * s, self.ctl_r - 4.0 * s, cy + 10.0 * s),
            Kind::Button(_) => rf(self.ctl_r - 78.0 * s, cy - 13.0 * s, self.ctl_r, cy + 13.0 * s),
            Kind::Chip(_) => rf(0.0, 0.0, 0.0, 0.0),
        };
        let lr = r.left - 12.0 * s;
        if row.note.is_empty() {
            self.st.texts.push((rf(lx, top, lr, top + h), row.label, 0));
        } else {
            self.st.texts.push((rf(lx, top + 6.0 * s, lr, top + h * 0.55), row.label, 0));
            self.st.texts.push((rf(lx, top + h * 0.55, lr, top + h - 4.0 * s), row.note, 1));
        }
        self.st.widgets.push(Widget { r, kind, act });
        *self.y += h;
        self.st.seps.push((lx, self.right - 14.0 * s, *self.y - s.max(1.0)));
    }

    fn footnote(&mut self, t: &str) {
        let s = self.s;
        let h = 34.0 * s;
        self.st.texts.push((rf(self.left + 4.0 * s, *self.y, self.right, *self.y + h), t.to_string(), 1));
        *self.y += h + 4.0 * s;
    }

    /// Game names as removable chips, wrapped, then an "Add Running App…" chip.
    fn chips(&mut self, games: &[String], g: &Gfx) {
        let s = self.s;
        let pad = 12.0 * s;
        let mut x = self.left + pad;
        let mut y = *self.y + pad;
        let ch = 26.0 * s;
        let maxx = self.right - pad;
        let place = |w: f32, x: &mut f32, y: &mut f32| -> D2D_RECT_F {
            if *x + w > maxx {
                *x = self.left + pad;
                *y += ch + 8.0 * s;
            }
            let r = rf(*x, *y, *x + w, *y + ch);
            *x += w + 8.0 * s;
            r
        };
        for (i, name) in games.iter().enumerate() {
            let w = g.measure(&self.st.fmt_seg, name) + 40.0 * s;
            let r = place(w.min(maxx - self.left - pad * 2.0), &mut x, &mut y);
            self.st.widgets.push(Widget { r, kind: Kind::Chip(name.clone()), act: Act::RemoveGame(i) });
        }
        let label = "+ Add Running App…".to_string();
        let w = g.measure(&self.st.fmt_seg, &label) + 28.0 * s;
        let r = place(w, &mut x, &mut y);
        self.st.widgets.push(Widget { r, kind: Kind::Chip(label), act: Act::AddGame });
        *self.y = y + ch + pad;
    }
}
