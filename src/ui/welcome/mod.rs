//! The welcome window: four short steps for a new user (how it looks, the Dock, the menu bar and
//! the taskbar, what Windows may ask), each previewed by a small animated desktop at the top and
//! applied to the real one at once. Every step can be skipped, which puts back what it changed.
//!
//! Shown by itself only on a first start without a config file; again from System Settings >
//! General and from the logo menu (Alt). Drawn like the dialogs: a layered window rendered with
//! software Direct2D and the shared controls. Created when opened, destroyed when closed; the one
//! timer runs only while something moves. Closed at once in game mode.
//!
//! The window knows nothing of the app: choices go out as `Ask` (the app applies them with the
//! same code as System Settings) and the state comes back as `Choices`.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::gfx::*;
use crate::ui::motion::{self, Spring};
use crate::ui::settings::Act;
use crate::ui::textsize;
use crate::ui::widgets::fx::{self, Fx};
use crate::util::log;

mod draw; // the window: text, options, buttons
mod input; // mouse, keys and the window procedure
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--welcome-render)
mod stage; // the small animated desktop

#[cfg(aroot_dev)]
pub use shots::render_png;

/// Posted to the app's control window: `take_asks` has something.
pub const WM_APP_WELCOME: u32 = WM_APP + 500;
/// To itself: close (asked for while the state was in use).
const WM_WELCOME_CLOSE: u32 = WM_APP + 501;
const TIMER_ANIM: usize = 1;
const FRAME_MS: u32 = 10;
const CLASS: PCWSTR = w!("arootWelcome");

pub const STEPS: usize = 4;

// Geometry (DIP).
const W: f32 = 720.0;
const H: f32 = 552.0;
const STAGE_H: f32 = 252.0;
/// The options' card.
const CARD_X: f32 = 92.0;
const CARD_Y: f32 = 340.0;
const BTN_H: f32 = 28.0;
const SHADOW: f32 = 44.0;
/// How long the small Dock stays away to show how it hides.
const DEMO: Duration = Duration::from_millis(1500);

/// What the steps show and change, as the app has it now.
#[derive(Clone, Debug, PartialEq)]
pub struct Choices {
    /// 0 = Light, 1 = Dark, 2 = Auto.
    pub theme: u8,
    /// Index in `Accent::SWATCHES`.
    pub accent: u8,
    /// Liquid Glass, 0 = clear .. 1 = tinted.
    pub glass: f32,
    pub icon_size: f32,
    /// The magnified size over the resting one; None = off.
    pub mag: Option<f32>,
    /// 0 = when windows overlap, 1 = never, 2 = always (as `Act::DockMode`).
    pub dock_mode: u8,
    /// Displays connected, and where the Dock is (as `Act::DockDisplay`).
    pub displays: usize,
    pub dock_display: u8,
    pub bar_size: u8,
    pub all_bars: bool,
    pub hide_taskbar: bool,
    /// This PC has a battery, and the menu bar shows its percentage.
    pub battery: bool,
    pub battery_pct: bool,
    pub autostart: bool,
    pub takeover: bool,
    pub notify: bool,
    pub notify_busy: bool,
    pub notify_failed: bool,
}

/// What the window asks the app to do, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// An option, as in System Settings (`false`: a slider still being dragged).
    Set(Act, bool),
    /// Windows' shortcuts, and every app's notifications: on or off. Both end later.
    Takeover(bool),
    Notify(bool),
    /// This step is shown now: remember how things are.
    Step(usize),
    /// Skipped: put back what this step changed, from the choices the window showed.
    Undo(usize, Box<Choices>),
    /// The user closed the window.
    Closed,
}

/// What puts step `step`'s options back from `now` to `was`.
pub fn undo(step: usize, was: &Choices, now: &Choices) -> Vec<Ask> {
    let mut v = Vec::new();
    let mut set = |changed: bool, a: Act| {
        if changed {
            v.push(Ask::Set(a, true));
        }
    };
    match step {
        0 => {
            set(was.theme != now.theme, Act::Theme(was.theme));
            set(was.accent != now.accent, Act::Accent(was.accent));
            set(was.glass != now.glass, Act::Glass(was.glass));
        }
        1 => {
            set(was.icon_size != now.icon_size, Act::IconSize(was.icon_size));
            match (was.mag, now.mag) {
                (Some(m), n) => set(n != Some(m), Act::Mag(m)),
                (None, n) => set(n.is_some(), Act::MagOn),
            }
            set(was.dock_mode != now.dock_mode, Act::DockMode(was.dock_mode));
            set(was.dock_display != now.dock_display, Act::DockDisplay(was.dock_display));
        }
        2 => {
            set(was.bar_size != now.bar_size, Act::BarSize(was.bar_size));
            set(was.all_bars != now.all_bars, Act::BarDisplays(was.all_bars as u8));
            set(was.hide_taskbar != now.hide_taskbar, Act::HideTaskbar);
            set(was.battery_pct != now.battery_pct, Act::BatteryPct);
        }
        _ => {
            set(was.autostart != now.autostart, Act::Autostart);
            if was.takeover != now.takeover {
                v.push(Ask::Takeover(was.takeover));
            }
            if was.notify != now.notify || (now.notify_busy && !was.notify) {
                v.push(Ask::Notify(was.notify));
            }
        }
    }
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    Close,
    Back,
    Skip,
    Next,
    /// An option of the step, by its place.
    Row(usize),
}

struct Fonts {
    title: IDWriteTextFormat,
    body: IDWriteTextFormat,
    label: IDWriteTextFormat,
    note: IDWriteTextFormat,
    btn: IDWriteTextFormat,
    seg: IDWriteTextFormat,
    pic: IDWriteTextFormat,
    pic_sel: IDWriteTextFormat,
    icon: IDWriteTextFormat,
}

impl Fonts {
    fn new(g: &Gfx, s: f32) -> Result<Fonts> {
        let f = |size: f32, weight, align| -> Result<IDWriteTextFormat> {
            let t = g.text_format_scaled(size * s, s, weight)?;
            unsafe { t.SetTextAlignment(align)? };
            Ok(t)
        };
        let (c, l) = (DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING);
        let (normal, semi, bold) = (DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_WEIGHT_BOLD);
        Ok(Fonts {
            title: f(24.0, bold, c)?,
            body: f(13.0, normal, c)?,
            label: f(13.0, normal, l)?,
            note: f(11.0, normal, l)?,
            btn: f(13.0, normal, c)?,
            seg: f(12.0, normal, c)?,
            pic: f(11.0, normal, c)?,
            pic_sel: f(11.0, semi, c)?,
            icon: g.icon_format((15.0 * s).round())?,
        })
    }
}

/// Everything that moves: springs towards what the choices and the step say.
struct Anim {
    /// Where the small camera looks (scene units) and how close it is.
    x: Spring,
    y: Spring,
    zoom: Spring,
    /// 0 = light, 1 = dark.
    dark: Spring,
    glass: Spring,
    icon: Spring,
    mag: Spring,
    /// The pretended pointer over the Dock: there (0..1), and where (scene x).
    wave: Spring,
    wave_x: Spring,
    /// The Dock away (1), a window over its place (1), the Windows taskbar (1 = there).
    away: Spring,
    cover: Spring,
    taskbar: Spring,
    bar_h: Spring,
    /// The second display's menu bar, and the battery's percentage.
    bar2: Spring,
    pct: Spring,
    /// Which display the Dock is on (0 = main, 1 = second).
    side: Spring,
    /// The last step's badges: the scene steps back, and each one lit.
    perm: Spring,
    lit: [Spring; 3],
    /// The step's text and options coming in, the step dots.
    page: Spring,
    dot: Spring,
}

struct Win {
    g: Gfx,
    surf: Surface,
    f: Fonts,
    pal: Palette,
    s: f32,
    fg: HWND,
    /// The app's control window (`WM_APP_WELCOME`).
    to: HWND,
    gx: i32,
    gy: i32,
    c: Choices,
    step: usize,
    a: Anim,
    /// The switches' knobs, by option.
    sw: [Fx; 6],
    clock: motion::Clock,
    /// The small Dock comes back at this time (`DEMO`).
    demo: Option<Instant>,
    hits: Vec<(Hit, D2D_RECT_F)>,
    hover: Option<Hit>,
    press: Option<Hit>,
    /// The slider being dragged.
    drag: Option<usize>,
    /// Keyboard focus (its ring shows after Tab).
    focus: Option<Hit>,
    active: bool,
    tracking: bool,
    shown: bool,
    fade: Option<Instant>,
    timer: bool,
    /// The window's body with its shadow, drawn once per look: (key, picture).
    under: Option<(u64, ID2D1Bitmap)>,
}

thread_local! {
    static WIN: RefCell<Option<Win>> = const { RefCell::new(None) };
    static ASKS: RefCell<Vec<Ask>> = const { RefCell::new(Vec::new()) };
}

fn with_win<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

/// What the window asked for since the last call.
pub fn take_asks() -> Vec<Ask> {
    ASKS.with(|a| std::mem::take(&mut *a.borrow_mut()))
}

/// Queue `a`. true = the queue was empty: the app has to be told.
fn queue(q: &mut Vec<Ask>, a: Ask) -> bool {
    // Only a dragged slider's latest value counts.
    if let (Some(Ask::Set(x, false)), Ask::Set(y, _)) = (q.last(), &a) {
        if x.same(*y) {
            q.pop();
            q.push(a);
            return false;
        }
    }
    q.push(a);
    q.len() == 1
}

fn ask(to: HWND, a: Ask) {
    if ASKS.with(|q| queue(&mut q.borrow_mut(), a)) && !to.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(to), WM_APP_WELCOME, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && WIN.with(|w| w.try_borrow().map(|w| w.as_ref().is_some_and(|w| w.fg == h)).unwrap_or(false))
}

/// The choices as the window shows them (a change it just asked for included). None = closed.
pub fn choices() -> Option<Choices> {
    WIN.with(|w| w.try_borrow().ok().and_then(|w| w.as_ref().map(|w| w.c.clone())))
}

/// One of its sliders is being dragged.
pub fn dragging() -> bool {
    with_win(|w| w.drag.is_some()).unwrap_or(false)
}

/// The scale for display `mon` of scale `s`: with Windows' text size, never larger than fits.
fn fitted(s: f32, mon: &RECT) -> f32 {
    let (mw, mh) = textsize::size(mon);
    let z = s * textsize::zoom(s, (mw, mh), (W + 40.0, H + 60.0));
    z.min(mw / (W + 20.0)).min(mh / (H + 20.0))
}

/// Open the window (or bring it forward) on display `mon` of scale `s`, at `step`. `asked`: the
/// user chose it just now. By itself (a first start, after a game) it never takes the focus by
/// force: whatever is in front then may be a game that is still starting.
pub fn open(pal: &Palette, mon: RECT, s: f32, c: Choices, step: usize, to: HWND, asked: bool) {
    if let Some(h) = WIN.with(|w| w.try_borrow().ok().and_then(|w| w.as_ref().map(|w| w.fg))) {
        if asked {
            activate(h);
        }
        return;
    }
    match unsafe { create(pal, mon, s, c, step, to) } {
        Ok(w) => {
            let fg = w.fg;
            WIN.with(|k| *k.borrow_mut() = Some(w));
            with_win(|w| {
                ask(to, Ask::Step(w.step));
                w.start(&mon);
            });
            unsafe {
                let _ = ShowWindow(fg, if asked { SW_SHOW } else { SW_SHOWNOACTIVATE });
            }
            if asked {
                activate(fg);
            } else {
                // Only if Windows allows it (a first start does).
                let _ = unsafe { SetForegroundWindow(fg) };
            }
        }
        Err(e) => log(&format!("welcome window: {e}")),
    }
}

/// (Outside any borrow: this sends WM_ACTIVATE back to us.)
fn activate(fg: HWND) {
    unsafe {
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            crate::system::shell::activate_window(fg);
        }
    }
}

unsafe fn create(pal: &Palette, mon: RECT, s: f32, c: Choices, step: usize, to: HWND) -> Result<Win> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(input::wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let mut w = Win::new(*pal, fitted(s, &mon), c, step)?;
    // An ordinary window (Alt+Tab lists it): Windows' own prompts come up in front of it.
    w.fg = CreateWindowExW(WS_EX_LAYERED, CLASS, w!("Welcome to Aroot"), WS_POPUP, mon.left, mon.top, 1, 1, None, None, Some(hinst.into()), None)?;
    w.to = to;
    crate::system::shell::exclude_from_peek(w.fg);
    Ok(w)
}

/// The user closes it.
fn close(fg: HWND) {
    // A slider still held (Esc, Alt+F4) ends with its value, saved.
    with_win(|w| w.on_up(None));
    match WIN.with(|w| w.try_borrow_mut().map(|mut w| w.take())) {
        Ok(Some(w)) => {
            let to = w.to;
            w.destroy();
            ask(to, Ask::Closed);
        }
        Ok(None) => {}
        // Asked for from inside its own handler: right after it.
        Err(_) => unsafe {
            let _ = PostMessageW(Some(fg), WM_WELCOME_CLOSE, WPARAM(0), LPARAM(0));
        },
    }
}

/// Game mode or quit: gone at once. The step it was at, if it was open.
pub fn close_now() -> Option<usize> {
    let w = WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.take()))?;
    let step = w.step;
    w.destroy();
    take_asks();
    Some(step)
}

/// The app applied something, or an option changed elsewhere.
pub fn set_choices(c: Choices) {
    with_win(|w| w.set_choices(c));
}

/// Theme, accent or transparency changed.
pub fn set_palette(pal: &Palette) {
    with_win(|w| {
        w.pal = *pal;
        w.aim();
        w.redraw();
    });
}

/// Windows' text size changed: the new size, in the middle of its display again.
pub fn text_size_changed() {
    with_win(|w| {
        let mon = textsize::monitor_of(w.fg);
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(w.fg) }.max(96);
        w.set_scale(fitted(dpi as f32 / 96.0, &mon));
        w.center(&mon);
        w.redraw();
    });
}

impl Win {
    fn new(pal: Palette, s: f32, c: Choices, step: usize) -> Result<Win> {
        let g = crate::ui::dialog::shared_gfx()?;
        let surf = Surface::new(&g, 1, 1)?;
        let f = Fonts::new(&g, s)?;
        let at = Spring::at;
        let a = Anim {
            x: at(0.0),
            y: at(0.0),
            zoom: at(1.0),
            dark: at(0.0),
            glass: at(0.0),
            icon: at(0.0),
            mag: at(1.0),
            wave: at(0.0),
            wave_x: at(0.0),
            away: at(0.0),
            cover: at(0.0),
            taskbar: at(0.0),
            bar_h: at(0.0),
            bar2: at(0.0),
            pct: at(0.0),
            side: at(0.0),
            perm: at(0.0),
            lit: [at(0.0); 3],
            page: at(1.0),
            dot: at(0.0),
        };
        let mut w = Win {
            g,
            surf,
            f,
            pal,
            s,
            fg: HWND::default(),
            to: HWND::default(),
            gx: 0,
            gy: 0,
            c,
            step: step.min(STEPS - 1),
            a,
            sw: [Fx::rest(&fx::Target::default()); 6],
            clock: motion::Clock::new(),
            demo: None,
            hits: Vec::new(),
            hover: None,
            press: None,
            drag: None,
            focus: None,
            active: true,
            tracking: false,
            shown: false,
            fade: None,
            timer: false,
            under: None,
        };
        w.aim();
        w.settle();
        Ok(w)
    }

    /// Room around the body for its shadow (px).
    fn margin(&self) -> f32 {
        (SHADOW * self.s).ceil()
    }

    fn size(&self) -> (f32, f32) {
        ((W * self.s).round(), (H * self.s).round())
    }

    fn set_scale(&mut self, s: f32) {
        if (s - self.s).abs() < 0.001 {
            return;
        }
        if let Ok(f) = Fonts::new(&self.g, s) {
            self.f = f;
            self.s = s;
            self.under = None;
        }
    }

    fn center(&mut self, mon: &RECT) {
        let (w, h) = self.size();
        let (mw, mh) = textsize::size(mon);
        self.gx = mon.left + ((mw - w) / 2.0).round() as i32;
        self.gy = mon.top + ((mh - h) * 0.4).round().max(0.0) as i32;
    }

    fn start(&mut self, mon: &RECT) {
        self.center(mon);
        self.shown = true;
        self.fade = Some(Instant::now());
        // The first step comes in like the others.
        self.a.page = Spring::at(0.0);
        self.aim();
        self.redraw();
    }

    fn redraw(&mut self) {
        if self.shown {
            self.paint(false);
            self.present();
        }
    }

    fn present(&self) {
        let (a, _) = fade_alpha(self.fade);
        let m = self.margin() as i32;
        self.surf.present(self.fg, self.gx - m, self.gy - m, (a * 255.0).round() as u8);
    }

    /// Something has to move: frames until it has arrived.
    fn arm(&mut self) {
        if !self.timer && self.shown {
            self.timer = true;
            self.clock.reset();
            self.next_frame(FRAME_MS);
        }
    }

    fn next_frame(&self, ms: u32) {
        unsafe {
            SetTimer(Some(self.fg), TIMER_ANIM, ms, None);
        }
    }

    /// `TIMER_ANIM`: one frame, or the end of the motion.
    fn tick(&mut self) {
        let (_, fading) = fade_alpha(self.fade);
        if !fading {
            self.fade = None;
        }
        if self.demo.is_some_and(|t| Instant::now() >= t) {
            self.demo = None;
            self.aim();
        }
        let dt = self.clock.dt();
        let moving = self.step_anim(dt);
        self.redraw();
        if moving || fading {
            return;
        }
        match self.demo {
            // Asleep until the Dock's demonstration ends.
            Some(t) => {
                self.clock.reset();
                self.next_frame(t.saturating_duration_since(Instant::now()).as_millis() as u32 + FRAME_MS);
            }
            None => {
                self.timer = false;
                unsafe {
                    let _ = KillTimer(Some(self.fg), TIMER_ANIM);
                }
            }
        }
    }

    /// Point every spring at what the step and the choices say now.
    fn aim(&mut self) {
        let (c, a) = (&self.c, &mut self.a);
        let two = c.displays > 1;
        let (x, y, z) = stage::camera(self.step, two);
        a.x.set(x);
        a.y.set(y);
        a.zoom.set(z);
        a.dark.set(self.pal.dark as u8 as f32);
        a.glass.set(c.glass);
        a.icon.set(stage::icon(c.icon_size));
        a.mag.set(c.mag.unwrap_or(1.0));
        let dock = self.step == 1;
        let demo = dock && self.demo.is_some();
        a.wave.set((dock && !demo && c.mag.is_some()) as u8 as f32);
        a.wave_x.set(if dock { stage::MAIN_W * 0.5 } else { stage::MAIN_W * 0.26 });
        // How it hides: a window comes over its place (or not), and it goes away for a moment.
        a.cover.set((demo && c.dock_mode != 2) as u8 as f32);
        a.away.set((demo && c.dock_mode != 1) as u8 as f32);
        a.taskbar.set(!c.hide_taskbar as u8 as f32);
        a.bar_h.set([7.0, 8.0, 9.5][c.bar_size.min(2) as usize]);
        a.bar2.set(c.all_bars as u8 as f32);
        a.pct.set(c.battery_pct as u8 as f32);
        a.side.set((two && c.dock_display >= 2) as u8 as f32);
        a.perm.set((self.step == 3) as u8 as f32);
        for (k, on) in [c.autostart, c.takeover, c.notify || c.notify_busy].into_iter().enumerate() {
            a.lit[k].set(on as u8 as f32);
        }
        a.dot.set(self.step as f32);
        a.page.set(1.0);
        self.arm();
        // The next frame now, not at the end of a demonstration.
        if self.shown && self.timer {
            self.next_frame(FRAME_MS);
        }
    }

    /// Everything where it is going at once (the first frame, Reduce Motion, renders).
    fn settle(&mut self) {
        for s in self.a.all() {
            s.x = s.target;
            s.v = 0.0;
        }
        self.rest_switches();
    }

    fn rest_switches(&mut self) {
        let on = self.switches();
        for (f, on) in self.sw.iter_mut().zip(on) {
            *f = Fx::rest(&fx::Target { on, ..Default::default() });
        }
    }

    /// The step's switches as amounts (0 for the options that are none).
    fn switches(&self) -> [f32; 6] {
        let mut on = [0.0; 6];
        for (k, r) in self.rows().iter().take(6).enumerate() {
            if let draw::Kind::Switch(v) = r.kind {
                on[k] = v as u8 as f32;
            }
        }
        on
    }

    /// Advance everything by `dt`. true = something still moves.
    fn step_anim(&mut self, dt: f32) -> bool {
        if crate::ui::appearance::reduce_motion() {
            // No travel: things are where they belong; only the page fades in.
            let page = self.a.page;
            self.settle();
            self.a.page = page;
            return self.a.page.step(motion::smooth(0.2), dt, 0.004);
        }
        let mut moving = false;
        let cam = motion::smooth(0.75);
        let soft = motion::smooth(0.45);
        let quick = motion::snappy(0.35);
        let a = &mut self.a;
        for s in [&mut a.x, &mut a.y] {
            moving |= s.step(cam, dt, 0.05);
        }
        moving |= a.zoom.step(cam, dt, 0.001);
        for s in [&mut a.dark, &mut a.glass, &mut a.wave, &mut a.perm, &mut a.cover, &mut a.taskbar, &mut a.away, &mut a.bar2, &mut a.pct, &mut a.side] {
            moving |= s.step(soft, dt, 0.002);
        }
        moving |= a.wave_x.step(motion::smooth(1.1), dt, 0.1);
        for s in [&mut a.icon, &mut a.bar_h] {
            moving |= s.step(quick, dt, 0.02);
        }
        moving |= a.mag.step(quick, dt, 0.004);
        for s in &mut a.lit {
            moving |= s.step(quick, dt, 0.004);
        }
        moving |= a.page.step(motion::smooth(0.42), dt, 0.003);
        moving |= a.dot.step(motion::snappy(0.4), dt, 0.004);
        let on = self.switches();
        let curves = fx::Curves::now();
        for (k, f) in self.sw.iter_mut().enumerate() {
            let press = (self.press == Some(Hit::Row(k))) as u8 as f32;
            moving |= f.step(&fx::Target { on: on[k], press, ..Default::default() }, &curves, dt);
        }
        moving
    }

    fn set_choices(&mut self, mut c: Choices) {
        if self.drag.is_some() {
            // The value under the pointer is ahead of the app's.
            (c.glass, c.icon_size, c.mag) = (self.c.glass, self.c.icon_size, self.c.mag);
        }
        if c != self.c {
            self.c = c;
            self.aim();
            self.redraw();
        }
    }

    /// Go to step `n`.
    fn go(&mut self, n: usize) {
        self.step = n;
        self.focus = None;
        self.hover = None;
        self.demo = None;
        self.a.page = Spring::at(0.0);
        self.rest_switches();
        self.aim();
        ask(self.to, Ask::Step(n));
        self.redraw();
    }

    /// An option was set to `a`: shown here at once, and asked of the app.
    fn choose(&mut self, a: Act, fin: bool) {
        let c = &mut self.c;
        let mut out = Ask::Set(a, fin);
        match a {
            Act::Theme(k) => c.theme = k,
            Act::Accent(k) => c.accent = k,
            Act::Glass(v) => c.glass = v,
            Act::IconSize(v) => c.icon_size = v,
            Act::Mag(v) => c.mag = Some(v),
            Act::MagOn => c.mag = if c.mag.is_some() { None } else { Some(1.75) },
            Act::DockMode(k) => {
                c.dock_mode = k;
                self.demo = Some(Instant::now() + DEMO);
            }
            Act::DockDisplay(k) => c.dock_display = k,
            Act::BarSize(k) => c.bar_size = k,
            Act::BarDisplays(k) => c.all_bars = k == 1,
            Act::HideTaskbar => c.hide_taskbar = !c.hide_taskbar,
            Act::BatteryPct => c.battery_pct = !c.battery_pct,
            Act::Autostart => c.autostart = !c.autostart,
            Act::Integration(0) => {
                c.takeover = !c.takeover;
                out = Ask::Takeover(c.takeover);
            }
            Act::Integration(_) => {
                if c.notify_busy {
                    return;
                }
                let on = !c.notify;
                (c.notify, c.notify_busy, c.notify_failed) = (false, on, false);
                out = Ask::Notify(on);
            }
            _ => return,
        }
        ask(self.to, out);
        self.aim();
        self.redraw();
    }

    fn destroy(self) {
        let fg = self.fg;
        drop(self);
        unsafe {
            let _ = KillTimer(Some(fg), TIMER_ANIM);
            let _ = DestroyWindow(fg);
        }
    }
}

impl Anim {
    fn all(&mut self) -> impl Iterator<Item = &mut Spring> {
        [
            &mut self.x,
            &mut self.y,
            &mut self.zoom,
            &mut self.dark,
            &mut self.glass,
            &mut self.icon,
            &mut self.mag,
            &mut self.wave,
            &mut self.wave_x,
            &mut self.away,
            &mut self.cover,
            &mut self.taskbar,
            &mut self.bar_h,
            &mut self.bar2,
            &mut self.pct,
            &mut self.side,
            &mut self.perm,
            &mut self.page,
            &mut self.dot,
        ]
        .into_iter()
        .chain(self.lit.iter_mut())
    }
}

#[cfg(any(test, aroot_dev))]
/// A laptop with a second display, everything as a new user has it.
fn sample() -> Choices {
    Choices {
        theme: 2,
        accent: 0,
        glass: 0.25,
        icon_size: 54.0,
        mag: Some(1.75),
        dock_mode: 0,
        displays: 2,
        dock_display: 0,
        bar_size: 1,
        all_bars: false,
        hide_taskbar: true,
        battery: true,
        battery_pct: true,
        autostart: false,
        takeover: false,
        notify: false,
        notify_busy: false,
        notify_failed: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipping_puts_a_step_back() {
        let was = sample();
        for step in 0..STEPS {
            assert!(undo(step, &was, &was).is_empty());
        }
        let now = Choices { theme: 1, glass: 0.8, icon_size: 70.0, mag: None, hide_taskbar: false, takeover: true, notify_busy: true, ..was.clone() };
        assert_eq!(undo(0, &was, &now), [Ask::Set(Act::Theme(2), true), Ask::Set(Act::Glass(0.25), true)]);
        assert_eq!(undo(1, &was, &now), [Ask::Set(Act::IconSize(54.0), true), Ask::Set(Act::Mag(1.75), true)]);
        assert_eq!(undo(2, &was, &now), [Ask::Set(Act::HideTaskbar, true)]);
        // Also while Windows still asks about the notifications.
        assert_eq!(undo(3, &was, &now), [Ask::Takeover(false), Ask::Notify(false)]);
        // Magnification was off: switched off again, not set to a size.
        let off = Choices { mag: None, ..was.clone() };
        assert_eq!(undo(1, &off, &was), [Ask::Set(Act::MagOn, true)]);
    }

    #[test]
    fn a_drag_asks_only_for_its_last_value() {
        let mut q = Vec::new();
        assert!(queue(&mut q, Ask::Step(0)));
        assert!(!queue(&mut q, Ask::Set(Act::Glass(0.1), false)));
        assert!(!queue(&mut q, Ask::Set(Act::Glass(0.2), false)));
        assert!(!queue(&mut q, Ask::Set(Act::Glass(0.3), true)));
        // A finished change stays.
        assert!(!queue(&mut q, Ask::Set(Act::Glass(0.4), false)));
        assert_eq!(q, [Ask::Step(0), Ask::Set(Act::Glass(0.3), true), Ask::Set(Act::Glass(0.4), false)]);
    }

    #[test]
    fn every_option_changes_and_is_undone_by_its_own_step() {
        for step in 0..STEPS {
            let mut w = Win::new(Palette::new(false, 0.25, crate::config::Accent::SWATCHES[0]), 1.0, sample(), step).expect("window state");
            let n = w.rows().len();
            assert!(n >= 3, "step {step}");
            for i in 0..n {
                let was = w.c.clone();
                let rows = format!("{:?}", w.rows());
                w.choose(w.other_value(i), true);
                assert_ne!(format!("{:?}", w.rows()), rows, "step {step}, option {i} shows its change");
                assert!(!undo(step, &was, &w.c).is_empty(), "step {step}, option {i} is undone");
                w.c = was;
            }
        }
        take_asks();
    }

    #[test]
    fn a_key_ends_a_drag_before_the_step_changes() {
        use windows::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
        take_asks();
        let mut w = Win::new(Palette::new(false, 0.25, crate::config::Accent::SWATCHES[0]), 1.0, sample(), 0).expect("window state");
        w.drag = Some(2);
        assert!(!w.on_key(VK_RETURN, false, false, false));
        // The slider's value is saved, and the pointer moves nothing of the next step.
        assert_eq!((w.step, w.drag), (1, None));
        assert_eq!(take_asks(), [Ask::Set(Act::Glass(0.25), true), Ask::Step(1)]);
    }

    #[test]
    fn every_step_comes_to_rest() {
        for step in 0..STEPS {
            let mut w = Win::new(Palette::new(true, 0.25, crate::config::Accent::SWATCHES[0]), 1.0, sample(), step).expect("window state");
            w.go((step + 1) % STEPS);
            // No timer is left running once a step has come in.
            assert!((0..600).any(|_| !w.step_anim(0.01)), "step {step}");
        }
        take_asks();
    }
}
