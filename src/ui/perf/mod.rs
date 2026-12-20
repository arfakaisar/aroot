//! The game stats panel (ADR-026): while a game fills one display and the menu bar and the Dock
//! live on another, a small glass panel there shows the game's frame rate, CPU and GPU load and
//! the CPU and GPU temperature, with a minute of history.
//!
//! Like a desktop widget (small family, `radii::WIDGET`), at the top left under the menu bar
//! (the top right is the banners'); drag it anywhere on that display (kept in `game_stats_at`).
//! Two windows like a banner: the glass and a layered window that draws on it; never
//! activated, so a click on it leaves the front app (the game) alone.
//!
//! Safety (vault: Game and Anti-cheat Safety, ADR-026): the numbers are read on a worker thread
//! once a second, only while the panel shows (`system::perf`): no driver, no handle to the
//! game, no injection. The worker and its trace session end when the panel goes.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::perf::{CpuTempSource, Fps, Sample};
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;

/// Posted to the app's control window: wParam = `PERF_*`.
pub const WM_APP_PERF: u32 = WM_APP + 190;
/// The panel's close button: hidden until the game ends (or Window › Show Game Stats).
pub const PERF_CLOSE: usize = 1;
/// "Enable" in the FPS slot: ask for the one-time permission (UAC).
pub const PERF_ENABLE: usize = 2;
/// The permission helper finished (`system::admin::start` posts this with wParam 0).
pub const PERF_ADMIN_DONE: usize = 0;
/// The panel was dragged somewhere else: `position()` is where, for config.ini.
pub const PERF_MOVED: usize = 3;
/// Movement before a press becomes a drag (DIP), as the desktop widgets.
const DRAG_SLOP: f32 = 4.0;

/// A small widget's family, a little wider for three columns of numbers (pt).
pub const WIDTH: f32 = 232.0;
pub const HEIGHT: f32 = 148.0;
const RADIUS: f32 = crate::ui::radii::WIDGET;
const PAD: f32 = 16.0;
/// Room around the body for the glass shadow and the close button.
const MARGIN: f32 = 30.0;
/// From the menu bar's bottom and the display's left edge (pt).
const INSET: f32 = 12.0;
const CLOSE_R: f32 = 9.0;
const CLOSE_AT: f32 = 6.0;
/// Seconds of history the sparklines show.
const HISTORY: usize = 60;
/// The worker's posted message: a new sample is in `Shared`.
const WM_SAMPLE: u32 = WM_APP + 1;
const CLASS: PCWSTR = w!("arootPerf");

/// What the panel shows for a game.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    /// The display (rcMonitor), its scale and the menu bar's bottom there.
    pub mon: RECT,
    pub s: f32,
    pub top: i32,
    /// The game's process id (from its window) and exe name (from the snapshot).
    pub pid: u32,
    pub game: String,
    /// Dragged here before: the body's top left from the display's top left (DIP).
    pub at: Option<(f32, f32)>,
}

/// The numbers on screen and their history.
#[derive(Clone, Default)]
pub struct View {
    pub now: Sample,
    pub fps: VecDeque<f32>,
    pub cpu: VecDeque<f32>,
    pub gpu: VecDeque<f32>,
    pub cpu_source: Option<CpuTempSource>,
    pub game: String,
}

impl View {
    fn push(&mut self, s: Sample, src: CpuTempSource) {
        let add = |q: &mut VecDeque<f32>, v: Option<f32>| {
            if q.len() == HISTORY {
                q.pop_front();
            }
            q.push_back(v.unwrap_or(f32::NAN));
        };
        add(&mut self.fps, if let Fps::Rate(r) = s.fps { Some(r.shown) } else { None });
        add(&mut self.cpu, s.cpu);
        add(&mut self.gpu, s.gpu);
        self.now = s;
        self.cpu_source = Some(src);
    }
}

/// Where the pointer is.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Hot {
    #[default]
    None,
    Body,
    Close,
    Enable,
    /// A temperature without a source: the hint explains it.
    CpuTemp,
    GpuTemp,
}

pub struct Fonts {
    caps: IDWriteTextFormat,
    name: IDWriteTextFormat,
    big: IDWriteTextFormat,
    label: IDWriteTextFormat,
    value: IDWriteTextFormat,
    note: IDWriteTextFormat,
    button: IDWriteTextFormat,
}

impl Fonts {
    pub fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let f = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight).or_else(|_| g.text_format(size * s, weight))?;
            unsafe {
                t.SetTextAlignment(align)?;
                let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                let sign = g.dw.CreateEllipsisTrimmingSign(&t).ok();
                let _ = t.SetTrimming(&trim, sign.as_ref());
            }
            Ok(t)
        };
        let (l, r, c) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_CENTER);
        let note = f(11.0, DWRITE_FONT_WEIGHT_NORMAL, l)?;
        unsafe {
            note.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            note.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
        }
        Ok(Fonts {
            // Widget type: capitals 11 bold, the big number 34 (as the Calendar widget's date),
            // rows 12 semibold / 12 (Control Center module text).
            caps: f(11.0, DWRITE_FONT_WEIGHT_BOLD, l)?,
            name: f(11.0, DWRITE_FONT_WEIGHT_NORMAL, r)?,
            big: f(34.0, DWRITE_FONT_WEIGHT_MEDIUM, l)?,
            label: f(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, l)?,
            value: f(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, r)?,
            note,
            button: f(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, c)?,
        })
    }
}

unsafe fn text(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, fmt: &IDWriteTextFormat, t: &str, r: D2D_RECT_F, c: D2D1_COLOR_F) {
    let v: Vec<u16> = t.encode_utf16().collect();
    brush.SetColor(&c);
    rt.DrawText(&v, fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
}

/// The panel's parts in body coordinates (px): FPS button, CPU and GPU temperature cells.
struct Parts {
    enable: D2D_RECT_F,
    cpu_temp: D2D_RECT_F,
    gpu_temp: D2D_RECT_F,
}

fn parts(body: D2D_RECT_F, s: f32) -> Parts {
    let (l, t) = (body.left, body.top);
    let row = |i: f32| t + (86.0 + i * 26.0) * s;
    let temp = |y: f32| rf(l + 104.0 * s, y, l + 140.0 * s, y + 22.0 * s);
    Parts { enable: rf(l + PAD * s, t + 38.0 * s, l + (PAD + 72.0) * s, t + 62.0 * s), cpu_temp: temp(row(0.0)), gpu_temp: temp(row(1.0)) }
}

/// A line of the last minute (NaN = no reading), scaled to `max`, in `r`.
unsafe fn spark(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, v: &VecDeque<f32>, max: f32, r: D2D_RECT_F, c: D2D1_COLOR_F, s: f32) {
    if v.len() < 2 || max <= 0.0 {
        return;
    }
    let dx = (r.right - r.left) / (HISTORY - 1) as f32;
    let x0 = r.right - dx * (v.len() - 1) as f32;
    let y = |x: f32| r.bottom - (x / max).clamp(0.0, 1.0) * (r.bottom - r.top);
    // The baseline, faint.
    brush.SetColor(&with_a(c, 0.18));
    rt.DrawLine(pt(r.left, r.bottom), pt(r.right, r.bottom), brush, 1.0 * s, None);
    brush.SetColor(&c);
    for i in 1..v.len() {
        let (a, b) = (v[i - 1], v[i]);
        if a.is_nan() || b.is_nan() {
            continue;
        }
        rt.DrawLine(pt(x0 + dx * (i - 1) as f32, y(a)), pt(x0 + dx * i as f32, y(b)), brush, 1.5 * s, None);
    }
}

fn pct(v: Option<f32>) -> String {
    v.map(|x| format!("{}%", x.round() as i32)).unwrap_or_else(|| "—".into())
}

fn deg(v: Option<f32>) -> String {
    v.map(|x| format!("{}°", x.round() as i32)).unwrap_or_else(|| "—".into())
}

/// Draw the panel at `body`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw(g: &Gfx, rt: &ID2D1RenderTarget, fonts: &Fonts, pal: &Palette, v: &View, body: D2D_RECT_F, s: f32, hot: Hot) {
    draw_glass_as(Glass::Regular, g, rt, body, RADIUS * s, s, pal, pal.menu_glass, true);
    let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else { return };
    let (l, t, r) = (body.left, body.top, body.right);
    let p = PAD * s;
    // Header: FPS in capitals, the game's name on the right.
    text(rt, &brush, &fonts.caps, "FPS", rf(l + p, t + 12.0 * s, l + p + 60.0 * s, t + 28.0 * s), pal.text2);
    text(rt, &brush, &fonts.name, &v.game, rf(l + p + 40.0 * s, t + 12.0 * s, r - p, t + 28.0 * s), pal.text2);
    let pr = parts(body, s);
    // The frame rate, or what it waits for.
    let big = rf(l + p, t + 28.0 * s, l + p + 84.0 * s, t + 70.0 * s);
    let side = rf(l + p + 88.0 * s, t + 36.0 * s, r - p, t + 64.0 * s);
    match v.now.fps {
        Fps::Rate(f) => {
            text(rt, &brush, &fonts.big, &format!("{}", f.shown.round() as i32), big, pal.text);
            let max = v.fps.iter().copied().filter(|x| !x.is_nan()).fold(30.0f32, f32::max) * 1.1;
            // The last minute above, then what the big number is made of: the frames the game
            // rendered itself (frame generation makes up the rest) and the 1% low.
            let lines = [f.rendered.map(|r| format!("{} rendered", r.round() as i32)), f.low.map(|l| format!("1% low {}", l.round() as i32))];
            // Body rows (pt): the sparkline, then 13 pt per line, all above the separator at 78.
            let (spark_top, spark_bottom) = match lines.iter().flatten().count() {
                0 => (36.0, 64.0),
                1 => (32.0, 56.0),
                _ => (30.0, 46.0),
            };
            spark(rt, &brush, &v.fps, max, rf(side.left, t + spark_top * s, side.right, t + spark_bottom * s), pal.accent, s);
            for (i, l) in lines.iter().flatten().enumerate() {
                let y = t + (spark_bottom + 2.0 + i as f32 * 13.0) * s;
                text(rt, &brush, &fonts.note, l, rf(side.left, y, side.right, y + 14.0 * s), pal.text2);
            }
        }
        Fps::NeedsPermission => {
            let b = pr.enable;
            let shape = rr(b.left, b.top, b.right, b.bottom, (b.bottom - b.top) / 2.0);
            brush.SetColor(&if hot == Hot::Enable { with_a(pal.accent, 0.85) } else { pal.accent });
            rt.FillRoundedRectangle(&shape, &brush);
            text(rt, &brush, &fonts.button, "Enable", b, pal.on_accent);
            text(rt, &brush, &fonts.note, "Needs a one-time permission", rf(b.right + 8.0 * s, t + 36.0 * s, r - p, t + 68.0 * s), pal.text2);
        }
        Fps::AfterSignOut => {
            text(rt, &brush, &fonts.big, "—", big, pal.text3);
            // Two lines, like the Enable note (one line cut it short).
            text(rt, &brush, &fonts.note, "Shows after you sign out and back in", rf(side.left, t + 36.0 * s, r - p, t + 68.0 * s), pal.text2);
        }
        Fps::Waiting => {
            text(rt, &brush, &fonts.big, "—", big, pal.text3);
            text(rt, &brush, &fonts.note, "Waiting for frames", side, pal.text2);
        }
        Fps::Off => {
            text(rt, &brush, &fonts.big, "—", big, pal.text3);
        }
    }
    brush.SetColor(&pal.separator);
    rt.FillRectangle(&rf(l + p, t + 78.0 * s, r - p, t + 78.0 * s + (1.0 * s).max(1.0)), &brush);
    // CPU and GPU: load, temperature, the last minute of load.
    for (i, (name, load, temp, hist, cell)) in [("CPU", v.now.cpu, v.now.cpu_temp, &v.cpu, pr.cpu_temp), ("GPU", v.now.gpu, v.now.gpu_temp, &v.gpu, pr.gpu_temp)].into_iter().enumerate() {
        let y = t + (86.0 + i as f32 * 26.0) * s;
        let line = |a: f32, b: f32| rf(l + a * s, y, l + b * s, y + 22.0 * s);
        text(rt, &brush, &fonts.label, name, line(PAD, 50.0), pal.text);
        text(rt, &brush, &fonts.value, &pct(load), line(50.0, 96.0), pal.text);
        text(rt, &brush, &fonts.value, &deg(temp), rf(cell.left, cell.top, cell.right, cell.bottom), if temp.is_some() { pal.text2 } else { pal.text3 });
        spark(rt, &brush, hist, 100.0, rf(l + 150.0 * s, y + 5.0 * s, r - p, y + 18.0 * s), pal.text2, s);
    }
    // A temperature that has no source: why (instead of a made-up number).
    let hint = match hot {
        Hot::CpuTemp if v.now.cpu_temp.is_none() => Some("Windows reports no CPU temperature without a driver, and anti-cheats block those. Run HWiNFO to show it here."),
        Hot::GpuTemp if v.now.gpu_temp.is_none() => Some("This graphics driver reports no temperature to Windows."),
        _ => None,
    };
    if let Some(h) = hint {
        let card = rf(l + 8.0 * s, t + 8.0 * s, r - 8.0 * s, t + 76.0 * s);
        let face = pal.opaque.unwrap_or(if pal.dark { col(0.17, 0.17, 0.18, 1.0) } else { col(0.98, 0.98, 0.99, 1.0) });
        brush.SetColor(&face);
        rt.FillRoundedRectangle(&rr(card.left, card.top, card.right, card.bottom, (RADIUS - 8.0) * s), &brush);
        text(rt, &brush, &fonts.note, h, rf(card.left + 10.0 * s, card.top + 8.0 * s, card.right - 10.0 * s, card.bottom - 6.0 * s), pal.text);
    }
    if matches!(hot, Hot::Body | Hot::Close | Hot::Enable | Hot::CpuTemp | Hot::GpuTemp) {
        crate::ui::notify::draw_close(rt, &brush, pal, (l + CLOSE_AT * s, t + CLOSE_AT * s), CLOSE_R * s, s, hot == Hot::Close, 1.0);
    }
}

// ---------------------------------------------------------------- the window

struct Panel {
    spec: Spec,
    host: GlassHost,
    fg: HWND,
    surf: Surface,
    fonts: Fonts,
    pal: Palette,
    view: View,
    hot: Hot,
    tracking: bool,
    /// The worker's mailbox (a new pid; dropped = stop).
    tx: Sender<u32>,
    drag: Option<Drag>,
}

/// A press on the panel: where it began, and the body's top left then (px).
struct Drag {
    px: i32,
    py: i32,
    ox: i32,
    oy: i32,
    /// Past the slop: the panel follows the pointer (else the release is a click).
    moved: bool,
    /// The body's top left now (px).
    x: i32,
    y: i32,
}

/// The worker's latest reading, taken by the panel on `WM_SAMPLE`.
type Shared = Arc<Mutex<Option<(Sample, CpuTempSource)>>>;

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn gfx() -> Option<Gfx> {
    crate::ui::dialog::shared_gfx().ok()
}

fn body_size(s: f32) -> (i32, i32) {
    ((WIDTH * s).round() as i32, (HEIGHT * s).round() as i32)
}

/// The body's top-left on screen: where it was dragged, kept on its display and under the
/// menu bar; else under the menu bar at the left.
fn origin(sp: &Spec) -> (i32, i32) {
    match sp.at {
        Some((x, y)) => clamp(sp, sp.mon.left + (x * sp.s).round() as i32, sp.mon.top + (y * sp.s).round() as i32),
        None => (sp.mon.left + (INSET * sp.s).round() as i32, sp.top + (INSET * sp.s).round() as i32),
    }
}

/// `(x, y)` moved so the whole body stays on the panel's display, below the menu bar.
fn clamp(sp: &Spec, x: i32, y: i32) -> (i32, i32) {
    let (w, h) = body_size(sp.s);
    let x = x.min(sp.mon.right - w).max(sp.mon.left);
    let y = y.min(sp.mon.bottom - h).max(sp.top.max(sp.mon.top));
    (x, y)
}

/// Where the panel was last dragged (DIP from its display's top left), for config.ini.
pub fn position() -> Option<(f32, f32)> {
    PANEL.with(|p| p.borrow().as_ref().and_then(|p| p.spec.at))
}

pub fn is_shown() -> bool {
    PANEL.with(|p| p.borrow().is_some())
}

pub fn owns(h: HWND) -> bool {
    PANEL.with(|p| p.borrow().as_ref().is_some_and(|p| p.fg == h || p.host.hwnd == h))
}

/// Show the panel for `spec` (or move it / follow a new game). Starts the 1 s worker.
pub fn show(spec: Spec, pal: &Palette, bd: Option<&Backdrop>) {
    let same_scale = PANEL.with(|p| p.borrow().as_ref().map(|p| p.spec.s == spec.s));
    match same_scale {
        Some(true) => {
            PANEL.with(|p| {
                if let Some(p) = p.borrow_mut().as_mut() {
                    if p.spec.pid != spec.pid {
                        let _ = p.tx.send(spec.pid);
                    }
                    p.view.game = spec.game.clone();
                    // A drop not yet saved by the app keeps its place.
                    let at = if p.spec.mon == spec.mon && p.spec.at.is_some() { p.spec.at } else { spec.at };
                    p.spec = Spec { at, ..spec };
                    p.pal = *pal;
                    p.paint();
                    p.place();
                }
            });
            return;
        }
        Some(false) => hide(),
        None => {}
    }
    let Some(g) = gfx() else { return };
    let Ok(fonts) = Fonts::new(&g, spec.s) else { return };
    let Ok((bg, fg)) = (unsafe { create() }) else { return };
    let Ok(surf) = Surface::new(&g, 1, 1) else {
        unsafe {
            let _ = DestroyWindow(fg);
            let _ = DestroyWindow(bg);
        }
        return;
    };
    let host = GlassHost::new(bd, bg, pal.dark);
    let shared: Shared = Arc::new(Mutex::new(None));
    let tx = start_worker(spec.pid, fg, shared.clone());
    SHARED.with(|s| *s.borrow_mut() = Some(shared));
    let mut p = Panel { view: View { game: spec.game.clone(), ..Default::default() }, spec, host, fg, surf, fonts, pal: *pal, hot: Hot::None, tracking: false, tx, drag: None };
    p.paint();
    p.place();
    unsafe {
        let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(fg, SW_SHOWNOACTIVATE);
    }
    p.host.shown();
    PANEL.with(|c| *c.borrow_mut() = Some(p));
}

/// Gone, with its worker and trace session (the worker stops them on its own thread).
pub fn hide() {
    let p = PANEL.with(|c| c.borrow_mut().take());
    SHARED.with(|s| *s.borrow_mut() = None);
    if let Some(p) = p {
        drop(p.tx);
        unsafe {
            let _ = DestroyWindow(p.fg);
            let bg = p.host.hwnd;
            drop(p.host);
            let _ = DestroyWindow(bg);
        }
    }
}

pub fn set_palette(pal: &Palette) {
    PANEL.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            p.pal = *pal;
            p.host.set_dark(pal.dark);
            p.paint();
            p.place();
        }
    });
}

pub fn recover(bd: Option<&Backdrop>) {
    PANEL.with(|c| {
        if let Some(p) = c.borrow_mut().as_mut() {
            p.host.recover(bd);
            p.host.invalidate();
            p.place();
        }
    });
}

impl Panel {
    fn paint(&mut self) {
        let Some(g) = gfx() else { return };
        let s = self.spec.s;
        let (w, h) = body_size(s);
        let m = (MARGIN * s).ceil();
        if self.surf.resize(w + 2 * m as i32, h + 2 * m as i32).is_err() {
            return;
        }
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw(&g, &rt, &self.fonts, &self.pal, &self.view, rf(m, m, m + w as f32, m + h as f32), s, self.hot);
            let _ = rt.EndDraw(None, None);
        }
    }

    /// The body's top left now (while dragged: under the pointer).
    fn origin(&self) -> (i32, i32) {
        match &self.drag {
            Some(d) if d.moved => (d.x, d.y),
            _ => origin(&self.spec),
        }
    }

    fn place(&mut self) {
        let s = self.spec.s;
        let (w, h) = body_size(s);
        let (x, y) = self.origin();
        let m = (MARGIN * s).ceil() as i32;
        self.host.place(x, y, w, h, RADIUS * s, true);
        self.surf.present(self.fg, x - m, y - m, 255);
    }

    fn hit(&self, p: POINT) -> Hot {
        let s = self.spec.s;
        let (w, h) = body_size(s);
        let (x, y) = self.origin();
        let (cx, cy) = (x as f32 + CLOSE_AT * s, y as f32 + CLOSE_AT * s);
        let (px, py) = (p.x as f32, p.y as f32);
        if (px - cx).powi(2) + (py - cy).powi(2) <= ((CLOSE_R + 2.0) * s).powi(2) {
            return Hot::Close;
        }
        if p.x < x || p.y < y || p.x >= x + w || p.y >= y + h {
            return Hot::None;
        }
        let pr = parts(rf(x as f32, y as f32, (x + w) as f32, (y + h) as f32), s);
        let inside = |r: D2D_RECT_F| px >= r.left && px < r.right && py >= r.top && py < r.bottom;
        if self.view.now.fps == Fps::NeedsPermission && inside(pr.enable) {
            Hot::Enable
        } else if inside(pr.cpu_temp) {
            Hot::CpuTemp
        } else if inside(pr.gpu_temp) {
            Hot::GpuTemp
        } else {
            Hot::Body
        }
    }

    /// The pointer moved with the button down: past the slop the panel follows it.
    fn drag_to(&mut self, p: POINT) {
        let slop = (DRAG_SLOP * self.spec.s).round() as i32;
        let spec = self.spec.clone();
        let Some(d) = self.drag.as_mut() else { return };
        if !d.moved && (p.x - d.px).abs() <= slop && (p.y - d.py).abs() <= slop {
            return;
        }
        d.moved = true;
        (d.x, d.y) = clamp(&spec, d.ox + p.x - d.px, d.oy + p.y - d.py);
        self.place();
    }

    /// The button came up (or the capture went away): a drag stays where it was dropped.
    /// true = it was a drag (not a click).
    fn drop_drag(&mut self) -> bool {
        let Some(d) = self.drag.take() else { return false };
        if !d.moved {
            return false;
        }
        let s = self.spec.s;
        self.spec.at = Some(((d.x - self.spec.mon.left) as f32 / s, (d.y - self.spec.mon.top) as f32 / s));
        self.place();
        post(PERF_MOVED);
        true
    }

    fn set_hot(&mut self, h: Hot) {
        if h != self.hot {
            self.hot = h;
            self.paint();
            self.place();
        }
    }
}

/// The 1 s reader: opens the counters (and the trace) on its own thread and posts each sample.
/// It ends when the panel drops its mailbox; the meter (trace session included) goes with it.
fn start_worker(pid: u32, fg: HWND, shared: Shared) -> Sender<u32> {
    let (tx, rx) = channel::<u32>();
    let to = fg.0 as isize;
    // An old panel's worker (a scale change) may still be ending: the meter's session turn
    // (`etw::claim`) keeps it from stopping or restarting this one's session, and a session
    // that ends is started again by the meter itself.
    let _ = std::thread::Builder::new().name("aroot-perf".into()).spawn(move || {
        let mut pid = pid;
        let mut meter = crate::system::perf::Meter::new(pid, true);
        loop {
            match rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(p) => {
                    pid = p;
                    meter.set_pid(pid, true);
                }
                Err(RecvTimeoutError::Timeout) => {
                    let s = meter.sample(pid);
                    if let Ok(mut g) = shared.lock() {
                        *g = Some((s, meter.cpu_source));
                    }
                    unsafe {
                        let _ = PostMessageW(Some(HWND(to as *mut _)), WM_SAMPLE, WPARAM(0), LPARAM(0));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(meter);
    });
    tx
}

unsafe fn create() -> Result<(HWND, HWND)> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(wndproc), hInstance: hinst.into(), hCursor: arrow_cursor(), lpszClassName: CLASS, ..Default::default() };
    // Fails once the class exists: fine.
    RegisterClassExW(&wc);
    let base = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
    let bg = CreateWindowExW(backdrop::EX_STYLE | base, CLASS, w!("aroot game stats glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    match CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("aroot game stats"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None) {
        Ok(fg) => {
            crate::system::shell::exclude_from_peek(bg);
            crate::system::shell::exclude_from_peek(fg);
            Ok((bg, fg))
        }
        Err(e) => {
            let _ = DestroyWindow(bg);
            Err(e)
        }
    }
}

fn post(what: usize) {
    unsafe {
        let _ = PostMessageW(Some(crate::app::ctrl_hwnd()), WM_APP_PERF, WPARAM(what), LPARAM(0));
    }
}

fn cursor() -> POINT {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    p
}

fn with_panel<R>(f: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    PANEL.with(|c| c.borrow_mut().as_mut().map(f))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            SetCursor(Some(arrow_cursor()));
            return LRESULT(1);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => return LRESULT(0),
        WM_SAMPLE => {
            let got = SHARED.with(|s| s.borrow().as_ref().and_then(|s| s.lock().ok().and_then(|mut g| g.take())));
            if let Some((s, src)) = got {
                with_panel(|p| {
                    p.view.push(s, src);
                    p.paint();
                    p.place();
                });
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let p = cursor();
            let grab = with_panel(|pn| {
                if matches!(pn.hit(p), Hot::Close | Hot::Enable | Hot::None) {
                    return false;
                }
                let (ox, oy) = pn.origin();
                pn.drag = Some(Drag { px: p.x, py: p.y, ox, oy, moved: false, x: ox, y: oy });
                true
            });
            if grab == Some(true) {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            // The mouse was taken away mid-drag (Alt+Tab, a system dialog): dropped there.
            with_panel(|pn| pn.drop_drag());
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let p = cursor();
            if with_panel(|pn| pn.drag.is_some()) == Some(true) {
                with_panel(|pn| pn.drag_to(p));
                return LRESULT(0);
            }
            with_panel(|pn| {
                if !pn.tracking {
                    let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    pn.tracking = TrackMouseEvent(&mut t).is_ok();
                }
                let h = pn.hit(p);
                pn.set_hot(h);
            });
            return LRESULT(0);
        }
        0x02A3 => {
            // WM_MOUSELEAVE
            with_panel(|pn| {
                pn.tracking = false;
                pn.set_hot(Hot::None);
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let p = cursor();
            // Taken before the capture goes (WM_CAPTURECHANGED then finds no drag).
            let dragged = with_panel(|pn| pn.drop_drag()).unwrap_or(false);
            if GetCapture() == hwnd {
                let _ = ReleaseCapture();
            }
            if dragged {
                return LRESULT(0);
            }
            match with_panel(|pn| pn.hit(p)) {
                Some(Hot::Close) => post(PERF_CLOSE),
                Some(Hot::Enable) => post(PERF_ENABLE),
                _ => {}
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ---------------------------------------------------------------- off-screen render

/// `aroot --perf-render [dir]`: the panel in its states (numbers with history, "Enable",
/// waiting, the CPU temperature hint), light and dark, as PNGs. No window, no reading.
#[cfg(aroot_dev)]
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let cfg = crate::config::Config::default();
    let mut report = Vec::new();
    let Some(g) = gfx() else {
        let _ = std::fs::write(dir.join("perf-render.txt"), "Direct2D failed");
        return;
    };
    let s = 2.0f32;
    let mut live = View { game: "SilverPalace.exe".into(), ..Default::default() };
    for i in 0..HISTORY {
        let t = i as f32;
        live.push(
            Sample { cpu: Some(38.0 + 9.0 * (t * 0.31).sin()), gpu: Some(86.0 + 8.0 * (t * 0.23).cos()), cpu_temp: None, gpu_temp: Some(71.0), fps: Fps::Rate(crate::system::perf::etw::Rates { shown: 72.0 + 1.5 * (t * 0.4).sin() - if i == 41 { 20.0 } else { 0.0 }, rendered: Some(36.0), low: Some(68.0) }) },
            CpuTempSource::None,
        );
    }
    let mut hw = live.clone();
    hw.now.cpu_temp = Some(78.0);
    let mut enable = live.clone();
    enable.now.fps = Fps::NeedsPermission;
    enable.fps.clear();
    let mut waiting = live.clone();
    waiting.now.fps = Fps::AfterSignOut;
    let runs = [("live", &live, Hot::None), ("hwinfo", &hw, Hot::None), ("enable", &enable, Hot::Enable), ("signout", &waiting, Hot::None), ("hint", &live, Hot::CpuTemp)];
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let Ok(fonts) = Fonts::new(&g, s) else { continue };
        for (name, v, hot) in runs.iter() {
            let path = dir.join(format!("perf-{name}-{theme}.png"));
            let r = (|| -> Result<()> {
                let (w, h) = body_size(s);
                let pad = (40.0 * s) as i32;
                let surf = Surface::new(&g, w + 2 * pad, h + 2 * pad)?;
                let rt: ID2D1RenderTarget = (*surf.rt).clone();
                let paper = if dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                unsafe {
                    rt.BeginDraw();
                    rt.Clear(Some(&paper.0));
                    if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(surf.w as f32, surf.h as f32), &[(0.0, paper.0), (1.0, paper.1)]) {
                        rt.FillRectangle(&rf(0.0, 0.0, surf.w as f32, surf.h as f32), &br);
                    }
                    let mid = col((paper.0.r + paper.1.r) / 2.0, (paper.0.g + paper.1.g) / 2.0, (paper.0.b + paper.1.b) / 2.0, 1.0);
                    set_sim_backdrop(Some(mid));
                    draw(&g, &rt, &fonts, &pal, v, rf(pad as f32, pad as f32, (pad + w) as f32, (pad + h) as f32), s, *hot);
                    set_sim_backdrop(None);
                    rt.EndDraw(None, None)?;
                }
                surf.save_png(&path)
            })();
            report.push(match r {
                Ok(()) => format!("wrote {}", path.display()),
                Err(e) => format!("failed {}: {e}", path.display()),
            });
        }
    }
    let _ = std::fs::write(dir.join("perf-render.txt"), report.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_a_minute() {
        let mut v = View::default();
        for i in 0..(HISTORY + 5) {
            v.push(Sample { cpu: Some(i as f32), ..Default::default() }, CpuTempSource::None);
        }
        assert_eq!(v.cpu.len(), HISTORY);
        assert_eq!(v.cpu.back().copied(), Some((HISTORY + 4) as f32));
        assert!(v.fps.back().unwrap().is_nan());
    }

    #[test]
    fn dragged_panel_stays_on_its_display() {
        let mon = RECT { left: 1920, top: 0, right: 1920 + 2560, bottom: 1600 };
        let sp = |at| Spec { mon, s: 1.5, top: 50, pid: 1, game: String::new(), at };
        let (w, h) = body_size(1.5);
        // Default: under the menu bar at the left.
        assert_eq!(origin(&sp(None)), (1920 + 18, 50 + 18));
        // Where it was dropped, in DIP from the display's top left.
        assert_eq!(origin(&sp(Some((400.0, 300.0)))), (1920 + 600, 450));
        // Never past the display's edges or over the menu bar.
        assert_eq!(origin(&sp(Some((10000.0, 10000.0)))), (mon.right - w, mon.bottom - h));
        assert_eq!(origin(&sp(Some((0.0, 0.0)))), (1920, 50));
    }

    #[test]
    fn numbers_or_a_dash() {
        assert_eq!(pct(Some(37.4)), "37%");
        assert_eq!(deg(None), "—");
    }
}
