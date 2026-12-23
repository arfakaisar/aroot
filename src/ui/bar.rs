//! macOS-style top menu bar: fully transparent (or glass), text adapts to the wallpaper.
//! Left: logo, app name (bold), then the front app's menu titles (ui/appmenus.rs).
//! Right: Focus, input menu, battery, Wi-Fi, Spotlight, Control Center, privacy indicator, date & time.
//! Event-driven: clock once per minute, battery/network via Windows notifications.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::System::Power::*;

use crate::ui::gfx::*;
use crate::ui::icons;
use crate::util::from_wide;

/// Titles shown before the front app is known.
pub const DEFAULT_TITLES: [&str; 4] = ["File", "Edit", "Window", "Help"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Seg {
    Logo,
    App,
    /// Title `i` of `Bar::titles` (the front app's menus).
    Menu(u8),
    Battery,
    /// The Focus symbol, only while a Windows Focus session is on (macOS shows the active
    /// Focus left of the status items). Click: Control Center's Focus view.
    Focus,
    /// The input menu: the front app's keyboard layout, only with more than one installed.
    Input,
    Wifi,
    Search,
    Control,
    /// The privacy indicator beside Control Center, only while the camera, the microphone or
    /// the location is in use. Click: which apps.
    Privacy,
    Clock,
    /// Workflow item `i` of `Bar::extras` (status items, a local extension's item).
    Extra(u8),
    /// Tray icon `i` of `Bar::tray` (an app's notification-area icon, ADR-009).
    Tray(u8),
    /// The overflow chevron (« / »): shows the hidden tray icons in the bar, left of it.
    TrayMore,
    /// Hidden tray icon `i` of the expanded overflow (`Bar::tray_inline`).
    TrayHidden(u8),
    /// The live capsule (`ui::live`): a timer, music, headphones that just connected.
    Live,
}

impl Seg {
    pub fn is_menu(self) -> bool {
        matches!(self, Seg::Logo | Seg::App | Seg::Menu(_) | Seg::Extra(_) | Seg::Input | Seg::Privacy | Seg::Live)
    }
}

/// A tray icon as the bar draws it.
#[derive(Clone)]
pub struct BarTray {
    pub id: u64,
    pub gen: u64,
    pub px: std::sync::Arc<icons::Pixels>,
}

/// A tray icon ready to draw.
struct TrayBmp {
    /// Made from this generation of the icon, with `tray_mono` like this.
    of: (u64, bool),
    /// A mask drawn in the bar's text colour (`icons::template`).
    tmpl: bool,
    bmp: ID2D1Bitmap,
}

pub struct Bar {
    pub bg: HWND,
    pub fg: HWND,
    pub host: crate::ui::backdrop::GlassHost,
    surf: Surface,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    s: f32,
    segs: Vec<(Seg, f32, f32)>,
    /// Segment whose menu is open (highlighted with a capsule).
    pub active: Option<Seg>,
    pub pressed: Option<Seg>,
    pub tracking: bool,
    pub app_name: String,
    /// The front app's menu titles after the app name (File, Edit, ..., Window, Help).
    pub titles: Vec<String>,
    /// (percent, power state): see `draw_battery`.
    pub battery: Option<(u8, Power)>,
    /// Battery Saver is on: the charge is yellow (macOS Low Power Mode).
    pub saver: bool,
    pub net_level: i32,
    /// The network icon: the Wi‑Fi arcs (how strong, without internet, off) or the Ethernet
    /// glyph, from the link that is up (`netlink::glyph`).
    pub glyph: crate::system::netlink::Glyph,
    pub show_percent: bool,
    /// A Windows Focus session is on: the moon shows left of the status items.
    pub focus: bool,
    /// The input item's code ("EN"); None = one keyboard layout, no item.
    pub input: Option<String>,
    /// In use now: camera, microphone, location (the privacy indicator).
    pub in_use: (bool, bool, bool),
    pub glass: bool,
    /// Workflow items shown left of the status icons (src/features).
    pub extras: Vec<crate::features::Extra>,
    /// The status items' order (`extras_order`), and the items on their way to another place.
    pub order: crate::ui::barorder::Order,
    pub slide: Slide,
    /// Over an app in full screen (ADR-032): on a solid face of its own, without glass or the
    /// windows' colours. `over_t` slides it in from the top edge (0 = away, 1 = down).
    pub over: bool,
    over_t: Spring,
    /// Tray icons in the menu bar (right of the extras), and whether the overflow chevron shows.
    pub tray: Vec<BarTray>,
    pub tray_more: bool,
    /// Tray icons kept out of the menu bar: they wait behind the overflow chevron.
    pub tray_hidden: Vec<BarTray>,
    /// The chevron's target: the hidden icons laid out in the bar (true) or folded away.
    pub tray_open: bool,
    /// A right click on a hidden icon opened its app's menu: the next app coming to the front is
    /// that menu, which must not fold the icons away under it.
    pub tray_keep: bool,
    /// The fold (0 = in the chevron, 1 = laid out), on a spring: interruptible both ways.
    tray_t: Spring,
    /// What the expanded overflow holds at the last layout, nearest the chevron first: icons that
    /// didn't fit in the bar, then the hidden ones (`Seg::TrayHidden` indexes it).
    tray_inline: Vec<BarTray>,
    /// Drawn tray icons by id.
    tray_bmps: std::collections::HashMap<u64, TrayBmp>,
    /// `tray_monochrome`: every tray icon as a template image (else only single-colour ones).
    pub tray_mono: bool,
    /// What runs right now, and the capsule that shows it.
    pub live: crate::ui::live::Live,
    capsule: crate::ui::live::Capsule,
    /// Dot before the clock: Some(true) = a vault date within 2 days (orange), Some(false) =
    /// one coming up soon (quiet, text colour). See `features::Workflow::clock_dot`.
    pub clock_dot: Option<bool>,
    /// White text (dark wallpaper) or black text (light wallpaper).
    pub light_text: bool,
    /// Wallpaper-tone bookkeeping (see `App::update_wallpaper_tone`): what the last tone was
    /// computed for, and a generation number so late answers of older requests are ignored.
    pub tone_key: String,
    pub tone_gen: isize,
    /// Its place in `BAR_RECTS` and in tone answers: 0 = the main bar, 1.. = the bars of other
    /// displays (`app/bars.rs`, ADR-028).
    pub slot: usize,
    /// With a bar on every display: the app window this bar is named after (0 = none yet).
    pub front: isize,
    /// Something it shows changed since it was drawn last.
    pub stale: bool,
    /// Another display is in use: the contents are dimmed (on a spring, 1 = full strength).
    dim: bool,
    dim_a: Spring,
    logo_px: Option<icons::Pixels>,
    /// The file it was read from, the size it was read at, and when the file last changed.
    logo_of: (String, u32, Option<std::time::SystemTime>),
    logo_bmp: Option<ID2D1Bitmap>,
    fmt: IDWriteTextFormat,
    fmt_bold: IDWriteTextFormat,
    /// The input item's letters.
    fmt_code: IDWriteTextFormat,
    /// The highlight capsule (open menu / pressed item): its edges and opacity follow springs,
    /// so it glides from title to title while the pointer slides along the bar and fades in
    /// and out instead of blinking.
    hl_x0: Spring,
    hl_x1: Spring,
    hl_a: Spring,
    /// The front app's name and titles fade in when they change (another app came forward).
    left_a: Spring,
    /// Travel copy: Windows' desktop switcher (4-finger swipe) covers the screen and draws only
    /// windows that belong to the desktops, never tool windows like this bar. This twin is not a
    /// tool window and not excluded from capture, so the switcher draws it on both desktops as they
    /// slide: each desktop seems to have its own bar. Empty (alpha 0) except while sliding.
    /// The switcher only draws windows that already show when it starts (a later constant-alpha
    /// or position change is ignored; new pixels are not): so the copy always sits on the bar
    /// with alpha 255 and this empty surface, and only its pixels change for a slide.
    pub travel_hwnd: HWND,
    travel: bool,
    travel_shown: bool,
    travel_empty: Surface,
    left_key: u64,
    clock: crate::ui::motion::Clock,
    /// Unibody fill (ui/barfill.rs): one premultiplied colour per column, cross-faded from
    /// `fill_from` to `fill_to` by `fill_t` (0..1). All zero = the bar is clear.
    fill_from: Vec<[f32; 4]>,
    fill_to: Vec<[f32; 4]>,
    fill_t: Spring,
    /// The fade under way ends clear (drop the all-zero row when it arrives).
    fill_clear_after: bool,
    /// Bumped whenever `fill_from` / `fill_to` change (with `fill_t`: what `fill_cache` shows).
    fill_gen: u64,
    /// The fill as last drawn: its key, the columns and their bitmap (None = nothing to draw).
    /// Rebuilt only when the fill changes or fades, not on every render of the bar.
    fill_cache: Option<FillCache>,
    /// The clock's text and its measured width (measured again only when the text changes).
    clock_w: (String, f32),
}

/// See `Bar::fill_cache`: (generation, fade position, contrast theme).
struct FillCache {
    key: (u64, u32, bool),
    view: Vec<[f32; 4]>,
    bmp: Option<ID2D1Bitmap>,
}

use crate::ui::barorder::{Item, Key, Slide};
use crate::ui::motion::Spring;

/// How many bars there can be: the main one and those of other displays.
pub const MAX_BARS: usize = 8;

/// Every menu bar's screen rect (left, top, right, bottom) by `Bar::slot`, for `over_bar`.
static BAR_RECTS: [[std::sync::atomic::AtomicI32; 4]; MAX_BARS] = [const { [const { std::sync::atomic::AtomicI32::new(0) }; 4] }; MAX_BARS];

fn bar_rects() -> impl Iterator<Item = [i32; 4]> {
    BAR_RECTS.iter().map(|b| b.each_ref().map(|a| a.load(std::sync::atomic::Ordering::Relaxed))).filter(|r| r[2] > r[0])
}

/// Is the screen point on a menu bar? Menus and panels hanging under the bar reach over it
/// with their transparent shadow margin; there the bar must get the mouse (sliding from title to
/// title, clicking the next title), not the menu window.
pub fn over_bar(x: i32, y: i32) -> bool {
    bar_rects().any(|[l, t, r, b]| x >= l && x < r && y >= t && y < b)
}

/// A window with rect `w` is on a menu bar's display and reaches up to that bar.
pub fn reaches_bar(w: &RECT) -> bool {
    bar_rects().any(|b| reaches(w, b))
}

/// `reaches_bar` for one bar `[l, t, r, b]`. Pure: unit tested.
fn reaches(w: &RECT, [l, t, r, b]: [i32; 4]) -> bool {
    w.top <= b + 8 && w.bottom > t && w.left < r && w.right > l
}

impl Bar {
    pub fn new(g: &Gfx, host: crate::ui::backdrop::GlassHost, fg: HWND) -> Result<Bar> {
        Ok(Bar {
            bg: host.hwnd,
            fg,
            host,
            surf: Surface::new(g, 1, 1)?,
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            s: 1.0,
            segs: Vec::new(),
            active: None,
            pressed: None,
            tracking: false,
            app_name: String::new(),
            titles: DEFAULT_TITLES.iter().map(|t| t.to_string()).collect(),
            battery: None,
            saver: false,
            net_level: 0,
            glyph: Default::default(),
            show_percent: true,
            focus: false,
            input: None,
            in_use: (false, false, false),
            glass: false,
            extras: Vec::new(),
            order: crate::ui::barorder::DEFAULT,
            slide: Slide::default(),
            over: false,
            over_t: Spring::at(0.0),
            tray: Vec::new(),
            tray_more: false,
            tray_hidden: Vec::new(),
            tray_open: false,
            tray_keep: false,
            tray_t: Spring::at(0.0),
            tray_inline: Vec::new(),
            tray_bmps: std::collections::HashMap::new(),
            tray_mono: true,
            live: Default::default(),
            capsule: Default::default(),
            clock_dot: None,
            light_text: true,
            tone_key: String::new(),
            tone_gen: 0,
            slot: 0,
            front: 0,
            stale: false,
            dim: false,
            dim_a: Spring::at(1.0),
            logo_px: None,
            logo_of: (String::new(), 0, None),
            logo_bmp: None,
            fmt: g.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_bold: g.text_format(13.0, DWRITE_FONT_WEIGHT_BOLD)?,
            fmt_code: g.text_format(CODE_TEXT, DWRITE_FONT_WEIGHT_BOLD)?,
            hl_x0: Spring::at(0.0),
            hl_x1: Spring::at(0.0),
            hl_a: Spring::at(0.0),
            left_a: Spring::at(1.0),
            travel_hwnd: HWND::default(),
            travel: false,
            travel_shown: true,
            travel_empty: Surface::new(g, 1, 1)?,
            left_key: 0,
            clock: crate::ui::motion::Clock::default(),
            fill_from: Vec::new(),
            fill_to: Vec::new(),
            fill_t: Spring::at(1.0),
            fill_clear_after: false,
            fill_gen: 0,
            fill_cache: None,
            clock_w: (String::new(), 0.0),
        })
    }

    /// Something in the bar is still moving (the next frame must render it).
    pub fn animating(&self) -> bool {
        let busy = |sp: &Spring| sp.x != sp.target || sp.v != 0.0;
        busy(&self.hl_x0) || busy(&self.hl_x1) || busy(&self.hl_a) || busy(&self.left_a) || busy(&self.fill_t) || busy(&self.tray_t) || busy(&self.dim_a) || busy(&self.over_t) || self.slide.busy() || self.capsule.animating()
    }

    /// One of this bar's windows.
    pub fn owns(&self, h: HWND) -> bool {
        h == self.bg || h == self.fg || h == self.travel_hwnd
    }

    /// What every bar shows alike (status items, tray icons, extras), from `o`. The front app's
    /// name and menus are each bar's own. true = something changed.
    pub fn share_from(&mut self, o: &Bar) -> bool {
        let tray = |a: &[BarTray], b: &[BarTray]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.id == y.id && x.gen == y.gen);
        let extras = |a: &[crate::features::Extra], b: &[crate::features::Extra]| a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.text == y.text && x.dot == y.dot && x.kind == y.kind && x.full == y.full);
        let same = (self.saver, self.order) == (o.saver, o.order)
            && (self.battery, self.net_level, self.glyph, self.show_percent, self.focus, self.in_use, self.tray_more, self.tray_mono, self.clock_dot)
                == (o.battery, o.net_level, o.glyph, o.show_percent, o.focus, o.in_use, o.tray_more, o.tray_mono, o.clock_dot)
            && self.input == o.input
            && self.live == o.live
            && tray(&self.tray, &o.tray)
            && tray(&self.tray_hidden, &o.tray_hidden)
            && extras(&self.extras, &o.extras);
        if same {
            return false;
        }
        (self.saver, self.order) = (o.saver, o.order);
        (self.battery, self.net_level, self.glyph, self.show_percent, self.focus) = (o.battery, o.net_level, o.glyph, o.show_percent, o.focus);
        (self.in_use, self.tray_more, self.tray_mono, self.clock_dot) = (o.in_use, o.tray_more, o.tray_mono, o.clock_dot);
        self.input.clone_from(&o.input);
        self.live.clone_from(&o.live);
        self.tray.clone_from(&o.tray);
        self.tray_hidden.clone_from(&o.tray_hidden);
        self.extras.clone_from(&o.extras);
        self.stale = true;
        true
    }

    /// Dimmed while another display is in use (macOS), or back to full strength: a short fade.
    /// true = changed.
    pub fn set_dim(&mut self, dim: bool) -> bool {
        if self.dim == dim {
            return false;
        }
        self.dim = dim;
        self.stale = true;
        if crate::ui::appearance::reduce_motion() {
            self.dim_a = Spring::at(if dim { 0.0 } else { 1.0 });
        } else {
            self.dim_a.set(if dim { 0.0 } else { 1.0 });
        }
        true
    }

    /// Over an app in full screen: slide in from the top edge (true) or back out; at once with
    /// Reduce Motion. The bar stays `over` until `end_over`.
    pub fn set_over(&mut self, down: bool) {
        if down && !self.over {
            self.over = true;
            self.over_t = Spring::at(0.0);
        }
        let to = if down { 1.0 } else { 0.0 };
        if crate::ui::appearance::reduce_motion() {
            self.over_t = Spring::at(to);
        } else {
            self.over_t.set(to);
        }
        self.stale = true;
    }

    /// Its slide out is done.
    pub fn over_gone(&self) -> bool {
        self.over && self.over_t.target == 0.0 && self.over_t.x == 0.0
    }

    /// Full screen is over, or the bar is away again: its usual look when it shows next.
    pub fn end_over(&mut self) {
        self.over = false;
        self.over_t = Spring::at(0.0);
        self.tracking = false;
        self.stale = true;
    }

    /// Lay the hidden tray icons out in the bar (true) or fold them into the chevron (false):
    /// ≈250 ms ease-out with no overshoot; `instant` = no slide. true = changed.
    pub fn set_tray_open(&mut self, open: bool, instant: bool) -> bool {
        let to = if open { 1.0 } else { 0.0 };
        if self.tray_open == open && (!instant || self.tray_t.x == to) {
            return false;
        }
        self.tray_open = open;
        self.tray_keep = false;
        if instant {
            self.tray_t = Spring::at(to);
        } else {
            self.tray_t.set(to);
        }
        true
    }

    /// Is any tray icon behind the chevron (hidden, or didn't fit at the last layout)?
    pub fn has_hidden_tray(&self) -> bool {
        !self.tray_inline.is_empty() || !self.tray_hidden.is_empty()
    }

    /// The tray icon of a segment (in the bar or in the expanded overflow).
    pub fn tray_id(&self, seg: Seg) -> Option<u64> {
        match seg {
            Seg::Tray(i) => self.tray.get(i as usize).map(|t| t.id),
            Seg::TrayHidden(i) => self.tray_inline.get(i as usize).map(|t| t.id),
            _ => None,
        }
    }

    /// The items that can change places with `key` (the status items, or the tray icons in the
    /// bar), left to right: each with its left and right edge.
    pub fn movable(&self, key: Key) -> Vec<(Key, f32, f32)> {
        let mut v: Vec<(Key, f32, f32)> = self
            .segs
            .iter()
            .filter_map(|&(seg, a, b)| {
                let k = match (key, seg) {
                    (Key::Item(_), _) => Key::Item(Item::of(seg)?),
                    (Key::Tray(_), Seg::Tray(_)) => Key::Tray(self.tray_id(seg)?),
                    _ => return None,
                };
                Some((k, a, b))
            })
            .collect();
        v.sort_by(|a, b| a.1.total_cmp(&b.1));
        v
    }

    /// Screen rects of the tray area (icons and chevron) and of each tray icon laid out in the
    /// bar (shell mode answers `Shell_NotifyIconGetRect` with them).
    pub fn tray_rects(&self) -> (RECT, Vec<(u64, RECT)>) {
        let r = |a: f32, b: f32| RECT { left: self.x + a.floor() as i32, top: self.y, right: self.x + b.ceil() as i32, bottom: self.y + self.h };
        let mut icons = Vec::new();
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for (s, a, b) in &self.segs {
            if let Some(id) = self.tray_id(*s) {
                icons.push((id, r(*a, *b)));
            }
            if matches!(s, Seg::Tray(_) | Seg::TrayHidden(_) | Seg::TrayMore) {
                lo = lo.min(*a);
                hi = hi.max(*b);
            }
        }
        let area = if lo <= hi { r(lo, hi) } else { RECT { left: self.x + self.w - self.h, top: self.y, right: self.x + self.w, bottom: self.y + self.h } };
        (area, icons)
    }

    /// Off-screen renders: the overflow at a given point of its fold.
    #[cfg(aroot_dev)]
    pub fn set_tray_fold(&mut self, open: bool, t: f32) {
        self.tray_open = open;
        self.tray_t = Spring::at(t);
        self.tray_t.target = if open { 1.0 } else { 0.0 };
    }

    /// Desktops start sliding (true): the travel copy shows the bar without the front app's name
    /// and menus (they belong to one desktop). Arrived (false): they fade in.
    pub fn set_travel(&mut self, on: bool) {
        if self.travel == on {
            return;
        }
        self.travel = on;
        if !on {
            if crate::ui::appearance::reduce_motion() {
                self.left_a = Spring::at(1.0);
            } else {
                self.left_a = Spring::at(0.0);
                self.left_a.set(1.0);
            }
        }
    }

    /// The fill as shown right now (premultiplied, one entry per column; empty = clear).
    fn fill_view(&self) -> Vec<[f32; 4]> {
        let t = self.fill_t.x.clamp(0.0, 1.0);
        if t >= 1.0 || self.fill_from.len() != self.fill_to.len() {
            return self.fill_to.clone();
        }
        self.fill_from.iter().zip(&self.fill_to).map(|(a, b)| std::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)).collect()
    }

    /// New unibody fill: straight colours per column (alpha 0 = clear there), or None = clear.
    /// Cross-fades from what is shown now (200 ms, instant with Reduce Motion). true = changed.
    pub fn set_fill(&mut self, row: Option<Vec<[f32; 4]>>, instant: bool) -> bool {
        let w = self.w.max(1) as usize;
        let to: Vec<[f32; 4]> = match row {
            Some(r) if r.iter().any(|c| c[3] > 0.0) => (0..w).map(|i| r.get(i).map(|c| [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]).unwrap_or([0.0; 4])).collect(),
            _ => Vec::new(),
        };
        let same = if to.is_empty() || self.fill_to.is_empty() {
            // Already clear, or already fading out to clear (don't restart that fade).
            to.is_empty() && (self.fill_to.is_empty() || self.fill_clear_after)
        } else {
            to.len() == self.fill_to.len() && to.iter().zip(&self.fill_to).all(|(a, b)| (0..4).all(|k| (a[k] - b[k]).abs() < 2.5 / 255.0))
        };
        if same {
            return false;
        }
        self.fill_gen += 1;
        let blank = vec![[0.0f32; 4]; w];
        let mut from = self.fill_view();
        if from.len() != w {
            from = blank.clone();
        }
        self.fill_to = if to.is_empty() { Vec::new() } else { to };
        if instant || crate::ui::appearance::reduce_motion() {
            self.fill_t = Spring::at(1.0);
            self.fill_from.clear();
        } else {
            self.fill_from = from;
            if self.fill_to.is_empty() {
                // Fading out: fade towards an all-clear row of the same width.
                self.fill_to = blank;
                self.fill_t = Spring::at(0.0);
                self.fill_t.set(1.0);
                self.fill_clear_after = true;
                return true;
            }
            self.fill_t = Spring::at(0.0);
            self.fill_t.set(1.0);
        }
        self.fill_clear_after = false;
        true
    }

    /// One animation step. true = something moved (render again).
    pub fn tick(&mut self) -> bool {
        if !self.animating() {
            self.clock.reset();
            return false;
        }
        let dt = self.clock.dt();
        let s = self.s.max(0.5);
        // Gliding between titles: quick and without overshoot (the capsule never passes the
        // title it is heading for). Fading: in fast, out a little slower (HIG).
        let glide = crate::ui::motion::smooth(0.2);
        let fade = if self.hl_a.target > self.hl_a.x { crate::ui::motion::smooth(0.1) } else { crate::ui::motion::smooth(0.24) };
        let mut moving = self.hl_x0.step(glide, dt, 0.2 * s);
        moving |= self.hl_x1.step(glide, dt, 0.2 * s);
        moving |= self.hl_a.step(fade, dt, 0.004);
        moving |= self.left_a.step(crate::ui::motion::smooth(0.22), dt, 0.004);
        moving |= self.dim_a.step(crate::ui::motion::smooth(0.22), dt, 0.004);
        // Overflow fold: a critically damped 0.28 s spring is the measured macOS 27 curve
        // (remaining distance 0.78, 0.61, 0.45 ... every 33 ms, done in ≈250 ms).
        moving |= self.tray_t.step(crate::ui::motion::smooth(0.28), dt, 0.002);
        moving |= self.over_t.step(crate::ui::motion::smooth(0.25), dt, 0.004);
        moving |= self.slide.step(dt, s);
        moving |= self.capsule.step(dt, s);
        // Unibody fill: the same 200 ms MyDockFinder uses, without its clear-frame flash.
        let filling = self.fill_t.step(crate::ui::motion::smooth(0.2), dt, 0.002);
        if !filling && self.fill_clear_after {
            self.fill_gen += 1;
            self.fill_clear_after = false;
            self.fill_to.clear();
            self.fill_from.clear();
        }
        moving | filling
    }

    pub fn configure(&mut self, g: &Gfx, mon: RECT, s: f32, height: f32, logo_path: &str) {
        self.s = s;
        self.x = mon.left;
        self.y = mon.top;
        self.w = mon.right - mon.left;
        self.h = (height * s).round() as i32;
        if let Ok(f) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_MEDIUM) {
            self.fmt = f;
        }
        if let Ok(f) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_BOLD) {
            self.fmt_bold = f;
        }
        if let Ok(f) = g.text_format(CODE_TEXT * s, DWRITE_FONT_WEIGHT_BOLD) {
            self.fmt_code = f;
        }
        let px = (self.h as f32 * 0.62).round() as u32;
        let changed = std::fs::metadata(logo_path).and_then(|m| m.modified()).ok();
        let logo = (logo_path.to_string(), px, changed);
        // (One that could not be read is tried again.)
        if self.logo_of != logo || self.logo_px.is_none() {
            self.logo_px = if logo_path.is_empty() { None } else { icons::load_image(logo_path, px, px) };
            self.logo_bmp = None;
            self.logo_of = logo;
        }
        let _ = self.surf.resize(self.w, self.h);
        // A fresh DIB is all zero: the travel copy's empty face, re-placed with the bar.
        if let Ok(e) = Surface::new(g, self.w, self.h) {
            self.travel_empty = e;
        }
        self.travel_shown = true;
        // New fonts and maybe a new width: measure and build the fill again.
        self.clock_w = (String::new(), 0.0);
        self.fill_gen += 1;
        if self.fill_to.len() != self.w.max(1) as usize {
            self.fill_to.clear();
            self.fill_from.clear();
            self.fill_t = Spring::at(1.0);
            self.fill_clear_after = false;
        }
    }

    pub fn update_battery(&mut self) -> bool {
        let mut st = SYSTEM_POWER_STATUS::default();
        let mut saver = false;
        let new = unsafe {
            if GetSystemPowerStatus(&mut st).is_ok() && st.BatteryFlag != 128 && st.BatteryFlag != 255 && st.BatteryLifePercent <= 100 {
                // Bit 8 = charging. On AC but full (or held at a charge limit) is not charging.
                let power = if st.ACLineStatus != 1 {
                    Power::Battery
                } else if st.BatteryFlag & 8 != 0 {
                    Power::Charging
                } else {
                    Power::Plugged
                };
                saver = st.SystemStatusFlag == 1;
                Some((st.BatteryLifePercent, power))
            } else {
                None
            }
        };
        let changed = (new, saver) != (self.battery, self.saver);
        (self.battery, self.saver) = (new, saver);
        changed
    }

    #[cfg(aroot_dev)]
    /// Render into the bar's surface only (no window is shown) and save it as a PNG
    /// (`aroot --menus-render`).
    pub fn snapshot(&mut self, g: &Gfx, pal: &Palette, path: &std::path::Path) -> Result<()> {
        self.render(g, pal);
        self.surf.save_png(path)
    }

    /// Is the segment laid out (shown) right now? Narrow screens drop some menu titles.
    pub fn has_seg(&self, seg: Seg) -> bool {
        self.segs.iter().any(|(s, _, _)| *s == seg)
    }

    /// Every laid-out segment as screen x ranges (demo scripts point at them).
    #[cfg(aroot_dev)]
    pub fn seg_list(&self) -> String {
        self.segs.iter().map(|(s, a, b)| format!("{s:?}={}..{}", self.x + *a as i32, self.x + *b as i32)).collect::<Vec<_>>().join(" ")
    }

    pub fn seg_at(&self, x: f32) -> Option<Seg> {
        self.segs.iter().find(|(_, a, b)| x >= *a && x <= *b).map(|(s, _, _)| *s)
    }

    /// Left screen x of a segment, for positioning menus.
    pub fn seg_screen_x(&self, seg: Seg) -> i32 {
        self.segs.iter().find(|(s, _, _)| *s == seg).map(|(_, a, _)| self.x + *a as i32).unwrap_or(self.x)
    }

    /// Left and right screen x of a segment, for positioning status panels (one the bar doesn't
    /// show: the bar's right end).
    pub fn seg_screen_span(&self, seg: Seg) -> (i32, i32) {
        self.segs.iter().find(|(s, _, _)| *s == seg).map_or((self.x + self.w, self.x + self.w), |(_, a, b)| (self.x + *a as i32, self.x + *b as i32))
    }

    /// Right screen x of a segment.
    pub fn seg_screen_right(&self, seg: Seg) -> i32 {
        self.segs.iter().find(|(s, _, _)| *s == seg).map(|(_, _, b)| self.x + *b as i32).unwrap_or(self.x + self.w)
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        self.stale = false;
        let s = self.s;
        let (w, h) = (self.w as f32, self.h as f32);
        let hpad = 10.0 * s;
        let mut segs = Vec::new();

        // ---- right (laid out right to left)
        let clock = clock_text();
        if clock != self.clock_w.0 {
            self.clock_w = (clock.clone(), g.measure(&self.fmt, &clock));
        }
        let clock_w = self.clock_w.1;
        let mut r = w - 10.0 * s;
        let clock_dot_w = if self.clock_dot.is_some() { 11.0 * s } else { 0.0 };
        let clock_x = r - clock_w - clock_dot_w - hpad * 2.0;
        segs.push((Seg::Clock, clock_x, r));
        r = clock_x;
        // Privacy indicator: beside Control Center, towards the clock (macOS).
        let (camera, mic, location) = self.in_use;
        let dot_w = if camera || mic { 16.0 * s } else { 0.0 };
        let arrow_w = if location { 16.0 * s } else { 0.0 };
        let privacy_x = r - dot_w - arrow_w;
        if privacy_x < r {
            segs.push((Seg::Privacy, privacy_x, r));
            r = privacy_x;
        }
        // Status items (macOS 27): ~16 DIP symbols of one weight on an even pitch, tray icons
        // on the same pitch (`STATUS_SLOT`); the glyphs are drawn in an 18 DIP box.
        let icon_w = STATUS_SLOT * s;
        let gpad = (STATUS_SLOT - 18.0) / 2.0 * s;
        let cc_x = r - icon_w;
        segs.push((Seg::Control, cc_x, r));
        r = cc_x;
        let pct = self.battery.map(|(p, _)| format!("{p}%")).unwrap_or_default();
        let pct_w = if self.battery.is_some() && self.show_percent { g.measure(&self.fmt, &pct) + 6.0 * s } else { 0.0 };
        // The input menu: a small plate with the layout's code.
        let code_w = self.input.as_ref().map(|c| (g.measure(&self.fmt_code, c) + 8.0 * s).max(18.0 * s));
        // The items that can be moved, in the user's order.
        let mut status_at: [Option<(f32, f32)>; crate::ui::barorder::COUNT] = Default::default();
        let mut keys: Vec<(Key, f32)> = Vec::new();
        for it in self.order.into_iter().rev() {
            let wide = match it {
                Item::Search | Item::Wifi => Some(icon_w),
                // The glyph (23.5 DIP body + nub) and a little air before the next item.
                Item::Battery => self.battery.map(|_| BATTERY_SLOT * s + pct_w + gpad * 2.0),
                Item::Input => code_w.map(|cw| cw + gpad * 2.0),
                Item::Focus => self.focus.then_some(icon_w),
            };
            let Some(wide) = wide else { continue };
            segs.push((it.seg(), r - wide, r));
            status_at[it as usize] = Some((r - wide, r));
            keys.push((Key::Item(it), r - wide));
            r -= wide;
        }
        let status_left = r;

        // ---- tray icons (menu bar extras of other apps, ADR-009): right to left before the
        // status icons. They give way first when space is short (into the overflow menu).
        let tpad = (STATUS_SLOT - TRAY_ICON) / 2.0 * s;
        let tray_w = STATUS_SLOT * s;
        let mut tray_pos: Vec<(usize, f32)> = Vec::new();
        let mut tx = status_left;
        // Icons that don't fit wait behind the chevron with the hidden ones (nearest it first).
        let mut inline: Vec<BarTray> = Vec::new();
        for (i, t) in self.tray.iter().enumerate().rev() {
            if tx - tray_w < w * 0.55 {
                inline.push(t.clone());
                continue;
            }
            tx -= tray_w;
            segs.push((Seg::Tray(i as u8), tx, tx + tray_w));
            tray_pos.push((i, tx));
            keys.push((Key::Tray(t.id), tx));
        }
        self.slide.place(keys);
        // Where each item is drawn: in its place, or on its way there.
        let drawn = |it: Item| {
            status_at[it as usize].map(|(a, b)| {
                let x = self.slide.at(Key::Item(it), a);
                (x, x + b - a)
            })
        };
        let (search_at, wifi_at, batt_at, input_at, focus_at) = (drawn(Item::Search), drawn(Item::Wifi), drawn(Item::Battery), drawn(Item::Input), drawn(Item::Focus));
        for (i, x) in &mut tray_pos {
            *x = self.slide.at(Key::Tray(self.tray[*i].id), *x);
        }
        inline.extend(self.tray_hidden.iter().cloned());
        self.tray_inline = inline;
        self.tray_bmps.retain(|id, _| self.tray.iter().chain(self.tray_hidden.iter()).any(|t| t.id == *id));

        // ---- workflow extras (status items, a local extension's item): right to left before the
        // status icons; they give way before ever crowding the app menus.
        let mut extra_pos: Vec<(usize, f32, f32)> = Vec::new();
        let mut extras_x = tx;
        for (i, e) in self.extras.iter().enumerate().rev() {
            let dot_w = if e.dot.is_some() { 11.0 * s } else { 0.0 };
            let x0 = extras_x - (g.measure(&self.fmt, &e.text) + dot_w + hpad * 2.0);
            if x0 < w * 0.42 {
                break;
            }
            segs.push((Seg::Extra(i as u8), x0, extras_x));
            extra_pos.push((i, x0, dot_w));
            extras_x = x0;
        }
        // The overflow chevron (« / »), leftmost of the extras (always reachable).
        let more_x = if self.tray_more || !self.tray_inline.is_empty() {
            let x0 = extras_x - tray_w;
            segs.push((Seg::TrayMore, x0, extras_x));
            extras_x = x0;
            Some(x0)
        } else {
            None
        };
        let logo = (h * 0.56).round();
        let full_app = if self.app_name.is_empty() { 0.0 } else { g.measure(&self.fmt_bold, &self.app_name) };

        // ---- the hidden tray icons, laid out left of the chevron while it is open (macOS 27).
        // Folding, they travel into the chevron while their spacing shrinks and fade out in the
        // second half; Reduce Motion: they stay in place and only fade. They never take the
        // logo and a shortened app name: what doesn't fit stays folded.
        let fold = self.tray_t.x.clamp(0.0, 1.0);
        let mut inline_pos: Vec<(usize, f32)> = Vec::new();
        let fade = if crate::ui::appearance::reduce_motion() { fold } else { crate::ui::motion::smoothstep(0.0, 0.6, fold) };
        if let Some(mx) = more_x {
            let floor = 10.0 * s + logo + hpad * 2.0 + full_app.min(70.0 * s) + 10.0 * s + 12.0 * s;
            let n = self.tray_inline.len().min(((mx - floor) / tray_w).floor().max(0.0) as usize);
            // The app menus make room at once when opening and get it back once folded.
            let room = if self.tray_open { 1.0 } else { fold };
            extras_x -= n as f32 * tray_w * room;
            let reach = if crate::ui::appearance::reduce_motion() { 1.0 } else { fold };
            for k in 0..n.min(u8::MAX as usize) {
                let x0 = mx - (k + 1) as f32 * tray_w * reach;
                if self.tray_open {
                    segs.push((Seg::TrayHidden(k as u8), x0, x0 + tray_w));
                }
                if fold > 0.002 {
                    inline_pos.push((k, x0));
                }
            }
        }

        // ---- the live capsule, left of all that: only in the room the app's name and menus (at
        // their middle spacing) leave.
        let raw: Vec<f32> = self.titles.iter().map(|t| g.measure(&self.fmt, t)).collect();
        let left_w = 10.0 * s + logo + hpad * 2.0 + full_app + raw.iter().sum::<f32>() + (raw.len() + 1) as f32 * 14.0 * s + 12.0 * s;
        let live_x = extras_x;
        extras_x -= self.capsule.place(&self.live, g, &self.fmt, s, live_x - left_w);
        if let Some((a, b)) = self.capsule.span(live_x, s) {
            segs.push((Seg::Live, a, b));
        }

        // ---- left: never runs into the right group. When space is short the app name is
        // shortened first (with an ellipsis), then menu titles are dropped from the end.
        let limit = extras_x - 12.0 * s;
        let mut x = 10.0 * s;
        segs.push((Seg::Logo, x, x + logo + hpad * 2.0));
        let logo_x = x + hpad;
        x += logo + hpad * 2.0;
        // When space is short the spacing between titles narrows first (HIG), then the app name
        // is shortened, then titles are dropped.
        // (`mpad`: the right group keeps its own spacing, `hpad`.)
        let mpad = [hpad, 7.0 * s, 5.0 * s]
            .into_iter()
            .find(|p| x + full_app + p * 2.0 + raw.iter().map(|w| w + p * 2.0).sum::<f32>() <= limit)
            .unwrap_or(5.0 * s);
        let titles: Vec<f32> = raw.iter().map(|w| w + mpad * 2.0).collect();
        let mut n_menus = self.titles.len().min(u8::MAX as usize);
        let mut app_w = full_app;
        loop {
            let room = limit - x - titles[..n_menus].iter().sum::<f32>();
            if full_app <= 0.0 {
                if room >= 0.0 || n_menus == 0 {
                    break;
                }
                n_menus -= 1;
                continue;
            }
            if full_app + mpad * 2.0 <= room {
                break;
            }
            let min_app = (70.0 * s).min(full_app);
            if room - mpad * 2.0 >= min_app || n_menus == 0 {
                app_w = (room - mpad * 2.0).max(0.0);
                break;
            }
            n_menus -= 1;
        }
        let app_text = if app_w >= full_app { self.app_name.clone() } else { fit_text(g, &self.fmt_bold, &self.app_name, app_w) };
        let app_w = if app_text.is_empty() { 0.0 } else { g.measure(&self.fmt_bold, &app_text).min(app_w.max(0.0)) };
        let app_x = x;
        if app_w > 0.0 {
            segs.push((Seg::App, x, x + app_w + mpad * 2.0));
            x += app_w + mpad * 2.0;
        }
        let mut menu_x = Vec::new();
        for (i, tw) in titles.iter().enumerate().take(n_menus) {
            segs.push((Seg::Menu(i as u8), x, x + tw));
            menu_x.push(x);
            x += tw;
        }
        self.segs = segs;

        // Highlight capsule: the open menu, else the pressed item.
        let want = [self.active, self.pressed].into_iter().flatten().find_map(|seg| self.segs.iter().find(|(x, _, _)| *x == seg).map(|(_, a, b)| (*a, *b)));
        match want {
            Some((a, b)) => {
                if self.hl_a.x < 0.02 && self.hl_a.target < 0.5 {
                    // Appearing from nothing: in place (only a move between titles glides).
                    self.hl_x0 = Spring::at(a);
                    self.hl_x1 = Spring::at(b);
                } else {
                    self.hl_x0.set(a);
                    self.hl_x1.set(b);
                }
                self.hl_a.set(1.0);
            }
            None => self.hl_a.set(0.0),
        }
        // Another app came forward: its name and titles fade in.
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.app_name.hash(&mut h);
            self.titles.hash(&mut h);
            h.finish()
        };
        if key != self.left_key {
            if self.left_key != 0 && !crate::ui::appearance::reduce_motion() {
                self.left_a = Spring::at(0.0);
                self.left_a.set(1.0);
            }
            self.left_key = key;
        }
        let left_a = if self.travel { 0.0 } else { self.left_a.x.clamp(0.0, 1.0) };

        let rt: &ID2D1RenderTarget = &self.surf.rt;
        // Unibody fill (none in a contrast theme: its own colours rule there): one row of
        // colours, stretched over the bar's height when drawn.
        let fill_key = (self.fill_gen, self.fill_t.x.to_bits(), pal.hc);
        let fill = match self.fill_cache.take() {
            Some(c) if c.key == fill_key => c,
            _ => {
                let view = if pal.hc { Vec::new() } else { self.fill_view() };
                let bmp = if view.iter().any(|c| c[3] > 0.002) {
                    let bytes: Vec<u8> = view.iter().flat_map(|c| [(c[2] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[0] * 255.0).round() as u8, (c[3] * 255.0).round() as u8]).collect();
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT { format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let size = D2D_SIZE_U { width: view.len() as u32, height: 1 };
                    unsafe { rt.CreateBitmap(size, Some(bytes.as_ptr() as *const _), view.len() as u32 * 4, &props).ok() }
                } else {
                    None
                };
                FillCache { key: fill_key, view, bmp }
            }
        };
        let view = &fill.view;
        let (glass, light_wall) = (self.glass, self.light_text);
        // Over an app in full screen the bar has a face of the theme's: its text goes with that.
        let over = self.over;
        // Text colours for the columns a..b: over the fill its own luminance decides and there is
        // no shadow (a flat title-bar colour needs none); over the wallpaper, the wallpaper tone.
        // So with two snapped windows each half of the bar gets the text that reads on it.
        let tone_for = |a: f32, b: f32| -> Tone {
            let (mut acc, mut n) = ([0f32; 4], 0f32);
            if !view.is_empty() && !over {
                let i0 = (a.max(0.0) as usize).min(view.len());
                let i1 = (b.max(0.0).ceil() as usize).min(view.len());
                for c in &view[i0..i1] {
                    for k in 0..4 {
                        acc[k] += c[k];
                    }
                    n += 1.0;
                }
            }
            let cover = if over {
                1.0
            } else if n > 0.0 {
                (acc[3] / n).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let light = if over {
                pal.dark
            } else if cover >= 0.5 { crate::ui::barfill::luminance(&[acc[0] / acc[3], acc[1] / acc[3], acc[2] / acc[3], 1.0]) <= 0.18 } else { light_wall };
            let fg = if pal.hc && (!glass || over) {
                pal.text
            } else if light {
                col(1.0, 1.0, 1.0, 0.96)
            } else {
                col(0.0, 0.0, 0.0, 0.88)
            };
            // No text shadow in a contrast theme (HIG Increase Contrast: no decorative effects).
            let mut sh = if pal.hc {
                col(0.0, 0.0, 0.0, 0.0)
            } else if light {
                col(0.0, 0.0, 0.0, 0.28)
            } else {
                col(1.0, 1.0, 1.0, 0.22)
            };
            sh.a *= 1.0 - cover;
            Tone { fg, sh, light }
        };
        // Status colours follow the tone under them (white text = dark variants), not the theme.
        let status = |t: &Tone| crate::ui::gfx::Palette::new(t.light, 0.0, crate::config::Accent::Blue);
        if self.logo_bmp.is_none() {
            if let Some(px) = &self.logo_px {
                self.logo_bmp = icons::to_bitmap(rt, px);
            }
        }
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let Ok(brush) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0 / 255.0), None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            // The glass face is drawn by DWM behind; without it (no Composition) tint here.
            if over {
                // Sliding in, all of it hangs above the edge; the window itself never moves (a
                // display above this one would show it).
                rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, -((1.0 - self.over_t.x.clamp(0.0, 1.0)) * h).round()));
                brush.SetColor(&pal.opaque.unwrap_or(D2D1_COLOR_F { a: 1.0, ..pal.menu_glass }));
            } else if self.glass && !crate::ui::backdrop::dwm_face() {
                brush.SetColor(&pal.glass);
            }
            // Transparent, but still clickable (alpha 1/255).
            rt.FillRectangle(&rf(0.0, 0.0, w, h), &brush);
            // Unibody fill: the row stretched over the bar's height (nearest neighbour: exact
            // columns, no fading at the top and bottom edges).
            if let Some(bmp) = fill.bmp.as_ref().filter(|_| !over) {
                rt.DrawBitmap(bmp, Some(&rf(0.0, 0.0, view.len() as f32, h)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, Some(&rf(0.0, 0.0, view.len() as f32, 1.0)));
            }

            // Another display is in use: everything on the bar at part strength (the fill and the
            // glass keep theirs).
            let strength = if over { 1.0 } else { dim_strength(self.dim_a.x, pal.hc) };
            if strength < 1.0 {
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: rf(0.0, 0.0, w, h),
                    geometricMask: std::mem::ManuallyDrop::new(None),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: windows_numerics::Matrix3x2::identity(),
                    opacity: strength,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                rt.PushLayer(&params, None);
            }

            // Highlight capsule for the open / pressed menu (a full capsule, like the macOS menu
            // bar), on its springs.
            let ha = self.hl_a.x.clamp(0.0, 1.0);
            if ha > 0.003 && self.hl_x1.x > self.hl_x0.x {
                let m = 2.0 * s;
                let mut c = if pal.hc {
                    pal.accent
                } else if tone_for(self.hl_x0.x, self.hl_x1.x).light {
                    col(1.0, 1.0, 1.0, 0.24)
                } else {
                    // Light bar: a neutral grey that darkens and desaturates what is under it,
                    // not a black wash (macOS 27 over #FDCA82: pill #D1B086, luma −13 %,
                    // saturation 0.49 → 0.36; this grey gives #D2B286).
                    col(0.55, 0.55, 0.55, 0.38)
                };
                c.a *= ha;
                brush.SetColor(&c);
                let rad = (h - 2.0 * m) / 2.0;
                rt.FillRoundedRectangle(&rr(self.hl_x0.x, m, self.hl_x1.x, h - m, rad), &brush);
            }

            let text_a = |brush: &ID2D1SolidColorBrush, t: &str, f: &IDWriteTextFormat, x: f32, a: f32, tn: &Tone| {
                let v: Vec<u16> = t.encode_utf16().collect();
                if tn.sh.a > 0.002 {
                    brush.SetColor(&D2D1_COLOR_F { a: tn.sh.a * a, ..tn.sh });
                    rt.DrawText(&v, f, &rf(x, 0.6 * s, x + 2000.0, h + 0.6 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                brush.SetColor(&D2D1_COLOR_F { a: tn.fg.a * a, ..tn.fg });
                rt.DrawText(&v, f, &rf(x, 0.0, x + 2000.0, h), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            };
            let text = |brush: &ID2D1SolidColorBrush, t: &str, f: &IDWriteTextFormat, x: f32, tn: &Tone| text_a(brush, t, f, x, 1.0, tn);

            // Logo
            let tn_logo = tone_for(logo_x, logo_x + logo);
            let ly = ((h - logo) / 2.0).round();
            if let Some(bmp) = &self.logo_bmp {
                rt.DrawBitmap(bmp, Some(&rf(logo_x, ly, logo_x + logo, ly + logo)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            } else {
                // Aroot's mark: four rounded squares (Arfa's choice, 2026-12-15).
                let q = logo * 0.40;
                let gap = logo * 0.12;
                let o = (logo - q * 2.0 - gap) / 2.0;
                for (sh, c) in [(0.6 * s, tn_logo.sh), (0.0, tn_logo.fg)] {
                    brush.SetColor(&c);
                    for (dx, dy) in [(0.0, 0.0), (q + gap, 0.0), (0.0, q + gap), (q + gap, q + gap)] {
                        let (x0, y0) = (logo_x + o + dx, ly + o + dy + sh);
                        rt.FillRoundedRectangle(&rr(x0, y0, x0 + q, y0 + q, q * 0.3), &brush);
                    }
                }
            }

            if app_w > 0.0 {
                text_a(&brush, &app_text, &self.fmt_bold, app_x + mpad, left_a, &tone_for(app_x, app_x + app_w + mpad * 2.0));
            }
            for ((t, mx), tw) in self.titles.iter().zip(&menu_x).zip(&titles) {
                text_a(&brush, t, &self.fmt, mx + mpad, left_a, &tone_for(*mx, mx + tw));
            }
            let tn_clock = tone_for(clock_x, w);
            if let Some(urgent) = self.clock_dot {
                // Urgent = filled orange dot; soon = a ring in the text colour (shape, not only colour).
                let d = 3.4 * s;
                let e = |dy: f32| D2D1_ELLIPSE { point: pt(clock_x + hpad + d, h / 2.0 + dy), radiusX: d, radiusY: d };
                let ring = |dy: f32| D2D1_ELLIPSE { point: pt(clock_x + hpad + d, h / 2.0 + dy), radiusX: d - 0.6 * s, radiusY: d - 0.6 * s };
                if urgent {
                    brush.SetColor(&tn_clock.sh);
                    rt.FillEllipse(&e(0.6 * s), &brush);
                    brush.SetColor(&status(&tn_clock).orange);
                    rt.FillEllipse(&e(0.0), &brush);
                } else {
                    brush.SetColor(&tn_clock.sh);
                    rt.DrawEllipse(&ring(0.6 * s), &brush, 1.2 * s, None);
                    brush.SetColor(&tn_clock.fg);
                    rt.DrawEllipse(&ring(0.0), &brush, 1.2 * s, None);
                }
            }
            text(&brush, &clock, &self.fmt, clock_x + hpad + clock_dot_w, &tn_clock);

            let cy = h / 2.0;
            let pair = |tn: &Tone| [(0.6 * s, tn.sh), (0.0, tn.fg)];
            if privacy_x < clock_x {
                let tn = tone_for(privacy_x, clock_x);
                let st = status(&tn);
                for (sh, c) in pair(&tn) {
                    if location {
                        brush.SetColor(&c);
                        draw_location(rt, &brush, g, privacy_x + arrow_w / 2.0, cy + sh, s);
                    }
                    if camera || mic {
                        // Both: the camera's, as macOS.
                        let dot = if camera { st.green } else { st.orange };
                        brush.SetColor(if sh > 0.0 { &c } else { &dot });
                        let (x, rad) = (clock_x - dot_w / 2.0, 3.2 * s);
                        if camera || !pal.hc {
                            let dot = D2D1_ELLIPSE { point: pt(x, cy + sh), radiusX: rad, radiusY: rad };
                            rt.FillEllipse(&dot, &brush);
                            if sh == 0.0 {
                                // A fine outline: the dot also stands out on a wallpaper of its colour.
                                brush.SetColor(&with_a(c, c.a * 0.30));
                                rt.DrawEllipse(&dot, &brush, 0.6 * s, None);
                            }
                        } else {
                            // Contrast theme: told apart by shape too (macOS: a square).
                            rt.FillRectangle(&rf(x - rad, cy + sh - rad, x + rad, cy + sh + rad), &brush);
                        }
                    }
                }
            }
            for (sh, c) in pair(&tone_for(cc_x, privacy_x)) {
                brush.SetColor(&c);
                draw_control_center(rt, &brush, cc_x + gpad, cy + sh, s);
            }
            if let Some((search_x, x1)) = search_at {
                for (sh, c) in pair(&tone_for(search_x, x1)) {
                    brush.SetColor(&c);
                    draw_search(rt, &brush, g, search_x + gpad, cy + sh, s);
                }
            }
            let (wifi_x, wifi_r) = wifi_at.unwrap_or_default();
            for (sh, c) in pair(&tone_for(wifi_x, wifi_r)) {
                brush.SetColor(&c);
                match self.glyph {
                    crate::system::netlink::Glyph::Wired(online) => draw_ethernet(rt, &brush, g, wifi_x + gpad + 9.0 * s, cy + sh, s, online, c),
                    crate::system::netlink::Glyph::WifiAlert => draw_wifi_alert(rt, &brush, g, wifi_x + gpad + 9.0 * s, cy + sh, s, c),
                    crate::system::netlink::Glyph::Wifi(bars) => draw_wifi(rt, &brush, g, wifi_x + gpad + 9.0 * s, cy + sh, s, bars, c),
                }
            }

            if let Some((fx, x1)) = focus_at {
                for (sh, c) in pair(&tone_for(fx, x1)) {
                    brush.SetColor(&c);
                    draw_moon(rt, &brush, g, fx + icon_w / 2.0, cy + sh, s);
                }
            }
            if let (Some(code), Some(cw), Some((input_x, x1))) = (&self.input, code_w, input_at) {
                let tn = tone_for(input_x, x1);
                let (x0, hh) = (input_x + gpad, 7.0 * s);
                let sw = (GLYPH_STROKE - 0.3) * s;
                for (sh, c) in pair(&tn) {
                    brush.SetColor(&c);
                    let y = (cy - hh).round() + sh;
                    rt.DrawRoundedRectangle(&rr(x0 + sw / 2.0, y + sw / 2.0, x0 + cw - sw / 2.0, y + hh * 2.0 - sw / 2.0, 3.6 * s), &brush, sw, None);
                }
                let tw = g.measure(&self.fmt_code, code);
                text(&brush, code, &self.fmt_code, x0 + (cw - tw) / 2.0, &tn);
            }
            if let (Some((p, power)), Some((batt_x, x1))) = (self.battery, batt_at) {
                let tn = tone_for(batt_x, x1);
                if self.show_percent {
                    text(&brush, &pct, &self.fmt, batt_x + gpad, &tn);
                }
                let bx = batt_x + gpad + pct_w;
                let st = status(&tn);
                for (sh, c) in pair(&tn) {
                    brush.SetColor(&c);
                    draw_battery(rt, &brush, bx, cy + sh, s, p, power, c, sh == 0.0, charge_colour(p, power, self.saver, c, &st));
                }
            }

            // Tray icons: template images in the text colour (macOS menu bar extras; with
            // `tray_monochrome` off only the single-colour ones), else in their own colours (B11).
            // Dimmed a touch while pressed.
            let mono = self.tray_mono;
            let mut tray_icon = |t: &BarTray, x0: f32, op: f32, tn: &Tone| {
                let of = (t.gen, mono);
                if self.tray_bmps.get(&t.id).is_none_or(|b| b.of != of) {
                    let tmpl = mono || icons::is_single_colour(&t.px);
                    let b = if tmpl { icons::to_bitmap(rt, &icons::template(&t.px)) } else { icons::to_bitmap(rt, &t.px) };
                    if let Some(bmp) = b {
                        self.tray_bmps.insert(t.id, TrayBmp { of, tmpl, bmp });
                    }
                }
                let Some(TrayBmp { tmpl, bmp: b, .. }) = self.tray_bmps.get(&t.id) else { return };
                let sz = TRAY_ICON * s;
                let (l, tp) = ((x0 + tpad).round(), (cy - sz / 2.0).round());
                if *tmpl {
                    // A mask needs aliased drawing (D2D); the icon's own edges stay smooth.
                    rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                    for (sh, c) in pair(tn) {
                        brush.SetColor(&with_a(c, c.a * op));
                        rt.FillOpacityMask(b, &brush, D2D1_OPACITY_MASK_CONTENT_GRAPHICS, Some(&rf(l, tp + sh, l + sz, tp + sz + sh)), None);
                    }
                    rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                } else {
                    rt.DrawBitmap(b, Some(&rf(l, tp, l + sz, tp + sz)), op, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            };
            for (i, x0) in &tray_pos {
                let op = if self.pressed == Some(Seg::Tray(*i as u8)) { 0.6 } else { 1.0 };
                tray_icon(&self.tray[*i], *x0, op, &tone_for(*x0, x0 + tray_w));
            }
            if let Some(mx) = more_x {
                // The expanded overflow, cut at the chevron's middle: the icons go into it.
                if !inline_pos.is_empty() {
                    rt.PushAxisAlignedClip(&rf(0.0, 0.0, mx + tray_w / 2.0, h), D2D1_ANTIALIAS_MODE_ALIASED);
                    for (k, x0) in &inline_pos {
                        let op = if self.pressed == Some(Seg::TrayHidden(*k as u8)) { 0.6 } else { 1.0 };
                        tray_icon(&self.tray_inline[*k], *x0, op * fade, &tone_for(*x0, x0 + tray_w));
                    }
                    rt.PopAxisAlignedClip();
                }
                // « = icons are hidden (click: show them), » = shown (click: fold them away).
                // The glyph flips at once with the click; only the icons move.
                for (sh, c) in pair(&tone_for(mx, mx + tray_w)) {
                    brush.SetColor(&c);
                    draw_chevrons(rt, &brush, g, mx + tray_w / 2.0, cy + sh, s, self.tray_open);
                }
            }

            let (a, b) = self.capsule.edges(live_x, s);
            if b > a {
                let tn = tone_for(a, b);
                let st = status(&tn);
                let ink = crate::ui::live::Ink { g, brush: &brush, fmt: &self.fmt, text: tn.fg, light: tn.light, orange: st.orange, green: st.green, red: st.red, hc: pal.hc, s, h };
                self.capsule.draw(rt, live_x, &ink);
            }

            for (i, x0, dot_w) in &extra_pos {
                let e = &self.extras[*i];
                let tn = tone_for(*x0, x0 + hpad * 2.0 + dot_w + g.measure(&self.fmt, &e.text));
                if let Some((r, gc, b)) = e.dot {
                    let d = 3.6 * s;
                    brush.SetColor(&tn.sh);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x0 + hpad + d, cy + 0.6 * s), radiusX: d, radiusY: d }, &brush);
                    brush.SetColor(&col(r, gc, b, 1.0));
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x0 + hpad + d, cy), radiusX: d, radiusY: d }, &brush);
                }
                text(&brush, &e.text, &self.fmt, x0 + hpad + dot_w, &tn);
            }
            if strength < 1.0 {
                rt.PopLayer();
            }
            if over {
                // Its lower edge, against whatever the app shows there.
                let lw = s.round().max(1.0);
                brush.SetColor(&pal.hairline);
                rt.FillRectangle(&rf(0.0, h - lw, w, h), &brush);
                rt.SetTransform(&windows_numerics::Matrix3x2::identity());
            }

            let _ = rt.EndDraw(None, None);
        }
        self.fill_cache = Some(fill);
        // While sliding only the travel copy shows (the bar itself is under the switcher; two
        // stacked copies would double every soft edge when it goes).
        self.surf.present(self.fg, self.x, self.y, if self.travel { 0 } else { 255 });
        if !self.travel_hwnd.is_invalid() {
            if self.travel {
                self.surf.present(self.travel_hwnd, self.x, self.y, 255);
                self.travel_shown = true;
            } else if self.travel_shown {
                self.travel_empty.present(self.travel_hwnd, self.x, self.y, 255);
                self.travel_shown = false;
            }
        }
        // (Drawn while hidden, a fullscreen app in front: no bar there.)
        self.publish_rect(unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.fg).as_bool() });
    }

    /// Set the bar's `BAR_RECTS` entry to its rect (`on`), or clear it while the bar's windows are hidden:
    /// no click-through strip and no unibody checks for a bar nobody sees.
    pub fn publish_rect(&self, on: bool) {
        let r = if on { [self.x, self.y, self.x + self.w, self.y + self.h] } else { [0; 4] };
        let Some(slot) = BAR_RECTS.get(self.slot) else { return };
        for (a, v) in slot.iter().zip(r) {
            a.store(v, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// How strong a bar's contents are drawn: `x` = 1 in use, 0 = another display is (macOS: about
/// half; a contrast theme keeps more).
fn dim_strength(x: f32, hc: bool) -> f32 {
    let low = if hc { 0.75 } else { 0.5 };
    low + (1.0 - low) * x.clamp(0.0, 1.0)
}

/// A sample tray icon for the off-screen renders: a coloured shape, `n` × `n` pixels.
#[cfg(aroot_dev)]
fn sample_icon(n: u32, kind: u32, c: (f32, f32, f32)) -> icons::Pixels {
    let mut data = vec![0u8; (n * n * 4) as usize];
    let r = n as f32 / 2.0;
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            let d = (dx * dx + dy * dy).sqrt();
            let inside = match kind % 4 {
                0 => r - 1.0 - d,
                1 => (r * 0.85 - dx.abs()).min(r * 0.85 - dy.abs()),
                2 => (r - 1.0 - d).min(d - r * 0.45),
                _ => r * 0.95 - dx.abs() - dy.abs(),
            };
            let a = inside.clamp(0.0, 1.0);
            let i = ((y * n + x) * 4) as usize;
            data[i] = (c.2 * a * 255.0) as u8;
            data[i + 1] = (c.1 * a * 255.0) as u8;
            data[i + 2] = (c.0 * a * 255.0) as u8;
            data[i + 3] = (a * 255.0) as u8;
        }
    }
    icons::Pixels { w: n, h: n, data, bbox: (0, 0, n, n), full: false }
}

/// `--bar-render <dir>`: the menu bar with sample tray icons as PNGs (light, warm and dark
/// backgrounds, at 2x), no window: the overflow folded, laid out, folding (60 / 30 %) and
/// unfolding (50 %), an open menu's highlight, the Wi-Fi strengths, the input menu and the
/// privacy indicator, the live capsule's states, a crowded bar with the overflow open, Battery Saver, another order of the
/// status items and one of them in the hand, the bar over an app in full screen (in place and half
/// way), the battery states, the Dock's name labels, and tooltips.
#[cfg(aroot_dev)]
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let Ok(g) = Gfx::new() else { return };
    let s = 2.0;
    let colours = [(0.95, 0.27, 0.23), (0.20, 0.62, 0.95), (0.30, 0.78, 0.35), (0.98, 0.70, 0.10), (0.62, 0.35, 0.90), (0.10, 0.70, 0.70), (0.90, 0.40, 0.70), (0.45, 0.45, 0.50)];
    let tray = |k: usize| BarTray { id: k as u64 + 1, gen: 1, px: std::sync::Arc::new(sample_icon((16.0 * s) as u32, k as u32, colours[k % colours.len()])) };
    for (tag, dark, bg) in [("light", false, [0.93, 0.93, 0.95]), ("warm", false, [0.99, 0.79, 0.51]), ("dark", true, [0.12, 0.13, 0.17])] {
        let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        for (wide, name) in [(1000.0, "bar"), (640.0, "crowded")] {
            let host = crate::ui::backdrop::GlassHost::new(None, HWND::default(), dark);
            let Ok(mut bar) = Bar::new(&g, host, HWND::default()) else { return };
            bar.configure(&g, RECT { left: 0, top: 0, right: (wide * s) as i32, bottom: (600.0 * s) as i32 }, s, 24.0, "");
            bar.set_fill(Some(vec![[bg[0], bg[1], bg[2], 1.0]; (wide * s) as usize]), true);
            bar.light_text = dark;
            bar.app_name = if name == "crowded" { "Visual Studio Code".into() } else { "Finder".into() };
            bar.titles = ["File", "Edit", "View", "Go", "Window", "Help"].iter().map(|t| t.to_string()).collect();
            bar.battery = Some((76, Power::Battery));
            bar.tray = (0..3).map(tray).collect();
            bar.tray_hidden = (3..8).map(tray).collect();
            bar.tray_more = true;
            let shot = |bar: &mut Bar, file: &str| {
                bar.render(&g, &pal);
                // Springs at rest (the highlight capsule fades in over frames in the app).
                bar.hl_x0 = Spring::at(bar.hl_x0.target);
                bar.hl_x1 = Spring::at(bar.hl_x1.target);
                bar.hl_a = Spring::at(bar.hl_a.target);
                bar.render(&g, &pal);
                let _ = bar.surf.save_png(&dir.join(format!("{file}-{tag}.png")));
            };
            if name == "crowded" {
                bar.set_tray_fold(false, 0.0);
                // (With an app of its own size of name and menus there is room for a little of it.)
                let app = std::mem::replace(&mut bar.app_name, "Notepad".into());
                let titles = bar.titles.clone();
                for (k, file, n) in [(1, "live-crowded-music", 3), (5, "live-crowded-device", 3), (2, "live-crowded-both", 4), (0, "live-crowded-timer", 5), (0, "live-crowded-none", 6)] {
                    bar.titles.clone_from(&titles);
                    bar.titles.truncate(n);
                    set_live(&mut bar, &g, &pal, live_sample(k), 1.0);
                    shot(&mut bar, file);
                }
                (bar.app_name, bar.titles) = (app, titles);
                set_live(&mut bar, &g, &pal, Default::default(), 1.0);
                shot(&mut bar, "crowded-folded");
                bar.set_tray_fold(true, 1.0);
                shot(&mut bar, "crowded-open");
                continue;
            }
            bar.set_tray_fold(false, 0.0);
            shot(&mut bar, "bar-folded");
            bar.set_tray_fold(true, 1.0);
            shot(&mut bar, "bar-open");
            bar.set_tray_fold(false, 0.6);
            shot(&mut bar, "bar-folding60");
            bar.set_tray_fold(false, 0.3);
            shot(&mut bar, "bar-folding30");
            bar.set_tray_fold(true, 0.5);
            shot(&mut bar, "bar-unfolding50");
            bar.set_tray_fold(false, 0.0);
            bar.active = Some(Seg::Menu(1));
            bar.battery = Some((45, Power::Charging));
            shot(&mut bar, "bar-menu-charging");
            bar.active = None;
            bar.focus = true;
            shot(&mut bar, "bar-focus");
            bar.focus = false;
            // The Wi-Fi strengths, no internet, off; the input menu; the privacy indicator.
            use crate::system::netlink::Glyph;
            for (k, gl) in [Glyph::Wifi(1), Glyph::Wifi(2), Glyph::Wifi(3), Glyph::WifiAlert, Glyph::Wifi(0)].into_iter().enumerate() {
                bar.glyph = gl;
                shot(&mut bar, &format!("wifi-{k}"));
            }
            bar.glyph = Glyph::Wifi(2);
            for (file, code, use_) in [("status-camera", "EN", (true, true, false)), ("status-mic", "ID", (false, true, false)), ("status-location", "EN2", (false, false, true)), ("status-all", "GB", (true, false, true))] {
                bar.input = Some(code.into());
                bar.in_use = use_;
                shot(&mut bar, file);
            }
            bar.active = Some(Seg::Privacy);
            shot(&mut bar, "status-privacy-open");
            bar.active = Some(Seg::Input);
            shot(&mut bar, "status-input-open");
            bar.active = None;
            // Battery Saver: on battery, and charging.
            bar.saver = true;
            shot(&mut bar, "saver");
            bar.battery = Some((76, Power::Battery));
            shot(&mut bar, "saver-battery");
            bar.saver = false;
            // Another order; then Spotlight in the hand, between two places.
            bar.focus = true;
            bar.order = crate::ui::barorder::order(&["spotlight".into(), "wifi".into()]);
            shot(&mut bar, "order");
            if let Some(x) = bar.slide.laid(Key::Item(Item::Search)) {
                bar.slide.drag = Some((Key::Item(Item::Search), x - 22.0 * s));
                shot(&mut bar, "order-drag");
                bar.slide.drag = None;
            }
            bar.order = crate::ui::barorder::DEFAULT;
            bar.focus = false;
            live_png(dir, &g, &pal, &mut bar, &shot);
            // Down over an app in full screen: in place, with a menu open, and half way.
            bar.set_over(true);
            bar.over_t = Spring::at(1.0);
            shot(&mut bar, "over");
            bar.active = Some(Seg::Menu(1));
            shot(&mut bar, "over-menu");
            bar.active = None;
            bar.over_t = Spring::at(0.5);
            shot(&mut bar, "over-half");
        }
        // The battery glyph large (4x): 100 % plugged, 45 % charging, 76 %, 15 % on battery; then
        // with Battery Saver on battery (76 %, 15 %) and charging.
        let s4 = 4.0;
        if let Ok(surf) = Surface::new(&g, 1090, 80) {
            let rt: &ID2D1RenderTarget = &surf.rt;
            let light = dark;
            let st = Palette::new(light, 0.0, crate::config::Accent::Blue);
            let fg = if light { col(1.0, 1.0, 1.0, 0.96) } else { col(0.0, 0.0, 0.0, 0.88) };
            unsafe {
                rt.BeginDraw();
                rt.Clear(Some(&col(bg[0], bg[1], bg[2], 1.0)));
                if let Ok(brush) = rt.CreateSolidColorBrush(&fg, None) {
                    for (k, (p, pw, saver)) in [
                        (100u8, Power::Plugged, false),
                        (45, Power::Charging, false),
                        (76, Power::Battery, false),
                        (15, Power::Battery, false),
                        (76, Power::Battery, true),
                        (15, Power::Battery, true),
                        (45, Power::Charging, true),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        draw_battery(rt, &brush, 30.0 + k as f32 * 150.0, 40.0, s4, p, pw, fg, true, charge_colour(p, pw, saver, fg, &st));
                    }
                }
                let _ = rt.EndDraw(None, None);
            }
            let _ = surf.save_png(&dir.join(format!("battery-{tag}.png")));
        }
    }
    crate::ui::dock::render_label_png(&g, dir);
    crate::ui::tip::render_png(&g, dir);
}

/// The live capsule's states for the renders: 0 = a timer, 1 = music, 2 = both, 3 = a timer's last
/// minute, 4 = paused, 5 = headphones, 6 = their battery low, 7 = music paused, without artwork.
#[cfg(aroot_dev)]
fn live_sample(k: usize) -> crate::ui::live::Live {
    use crate::system::devices::{Art, BtKind};
    use crate::ui::live::{Device, Live, Music, TimerView};
    let art = || {
        // A sunset: a warm sky, a sun, dark hills.
        let n = 64u32;
        let px = (0..n * n)
            .flat_map(|i| {
                let (x, y) = ((i % n) as f32 / n as f32, (i / n) as f32 / n as f32);
                let sun = (x - 0.62).hypot(y - 0.42) < 0.2;
                let hill = y > 0.72 + 0.1 * (x * 7.0).sin();
                let (r, g, b) = if hill { (0.20, 0.08, 0.30) } else if sun { (1.0, 0.86, 0.45) } else { (0.96 - 0.2 * y, 0.35 + 0.25 * y, 0.55 - 0.2 * y) };
                [(b * 255.0) as u8, (g * 255.0) as u8, (r * 255.0) as u8, 255]
            })
            .collect();
        Some(Art { size: n, px: std::sync::Arc::new(px) })
    };
    let timer = |text: &str, part: f32, paused: bool| Some(TimerView { text: text.into(), part, paused });
    let music = |playing: bool, art| Some(Music { title: "Blinding Lights".into(), playing, art });
    let phones = |level: u8| Some(Device { name: "AirPods Pro".into(), kind: BtKind::Headphones, level });
    match k {
        0 => Live { timer: timer("18 min", 0.72, false), ..Default::default() },
        1 => Live { music: music(true, art()), ..Default::default() },
        2 => Live { timer: timer("18 min", 0.72, false), music: music(true, art()), ..Default::default() },
        3 => Live { timer: timer("0:42", 0.07, false), ..Default::default() },
        4 => Live { timer: timer("7:35", 0.3, true), ..Default::default() },
        5 => Live { device: phones(80), ..Default::default() },
        6 => Live { device: phones(15), ..Default::default() },
        _ => Live { music: music(false, None), ..Default::default() },
    }
}

/// Show `live` as it is `part` (0..1) of the way in.
#[cfg(aroot_dev)]
fn set_live(bar: &mut Bar, g: &Gfx, pal: &Palette, live: crate::ui::live::Live, part: f32) {
    bar.live = live;
    bar.render(g, pal);
    bar.capsule.rest(part);
    // (Other menus for the sample: at rest too.)
    bar.left_a = Spring::at(1.0);
}

/// The live capsule in every state, with its menu open, on its way in, and in a contrast theme.
#[cfg(aroot_dev)]
fn live_png(dir: &std::path::Path, g: &Gfx, pal: &Palette, bar: &mut Bar, shot: &dyn Fn(&mut Bar, &str)) {
    for (k, name) in ["timer", "music", "both", "last", "paused", "device", "device-low", "music-paused"].into_iter().enumerate() {
        set_live(bar, g, pal, live_sample(k), 1.0);
        shot(bar, &format!("live-{name}"));
    }
    set_live(bar, g, pal, live_sample(1), 1.0);
    bar.active = Some(Seg::Live);
    shot(bar, "live-open");
    bar.active = None;
    bar.capsule.rest(0.45);
    shot(bar, "live-growing");
    if pal.dark {
        // A contrast theme: an outline, no status colours.
        let (white, black) = (col(1.0, 1.0, 1.0, 1.0), col(0.0, 0.0, 0.0, 1.0));
        let contrast = Palette { hc: true, glass: black, text: white, accent: col(0.1, 0.92, 1.0, 1.0), ..*pal };
        for (k, name) in [(2, "both"), (4, "paused"), (6, "device-low")] {
            set_live(bar, g, &contrast, live_sample(k), 1.0);
            bar.render(g, &contrast);
            let _ = bar.surf.save_png(&dir.join(format!("live-contrast-{name}.png")));
        }
    }
    set_live(bar, g, pal, Default::default(), 1.0);
}

/// The menu bars of several displays (`(width, height, scale, dimmed, app)`) for the off-screen
/// check of `app/bars.rs`, as `display<k>-<light|dark>.png`.
#[cfg(aroot_dev)]
pub fn render_displays(dir: &std::path::Path, bars: &[(i32, i32, f32, bool, &str)]) {
    let Ok(g) = Gfx::new() else { return };
    for (tag, dark, bg) in [("light", false, [0.93, 0.93, 0.95]), ("dark", true, [0.12, 0.13, 0.17])] {
        let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        let mut main: Option<Bar> = None;
        for (k, &(w, h, s, dim, app)) in bars.iter().enumerate() {
            let host = crate::ui::backdrop::GlassHost::new(None, HWND::default(), dark);
            let Ok(mut bar) = Bar::new(&g, host, HWND::default()) else { return };
            bar.slot = k;
            bar.configure(&g, RECT { left: 0, top: 0, right: w, bottom: h }, s, 24.0, "");
            bar.set_fill(Some(vec![[bg[0], bg[1], bg[2], 1.0]; w as usize]), true);
            bar.light_text = dark;
            bar.app_name = app.into();
            match &main {
                Some(m) => {
                    bar.share_from(m);
                }
                None => {
                    bar.battery = Some((76, Power::Battery));
                    bar.input = Some("EN".into());
                    bar.in_use = (true, false, false);
                    bar.tray = (0..3).map(|i| BarTray { id: i + 1, gen: 1, px: std::sync::Arc::new(sample_icon(32, i as u32, (0.2, 0.6, 0.9))) }).collect();
                    bar.tray_more = true;
                }
            }
            bar.set_dim(dim);
            bar.dim_a = Spring::at(bar.dim_a.target);
            bar.render(&g, &pal);
            let _ = bar.surf.save_png(&dir.join(format!("display{k}-{tag}.png")));
            main.get_or_insert(bar);
        }
    }
}

/// Text and shadow colours for one part of the bar (see `Bar::render`).
#[derive(Clone, Copy)]
struct Tone {
    fg: D2D1_COLOR_F,
    sh: D2D1_COLOR_F,
    light: bool,
}

/// White or black menu-bar text for a background of relative luminance `y` (HIG: pick the one
/// with more contrast; 0.18 is where both are equal). `current` adds hysteresis so a wallpaper
/// near the middle doesn't flip back and forth.
pub fn light_text_for(y: f32, current: Option<bool>) -> bool {
    match current {
        Some(true) => y <= 0.21,
        Some(false) => y < 0.15,
        None => y <= 0.18,
    }
}

/// Where the power comes from (macOS battery icon states).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Power {
    Battery,
    /// On the adapter but not charging (full, or held at a charge limit).
    Plugged,
    Charging,
}

/// Width the battery glyph takes in the bar (DIP): the 23.5 DIP body, its nub and a little air.
const BATTERY_SLOT: f32 = 28.0;

/// The pitch of the menu bar's status items and tray icons (DIP): one even rhythm, like the
/// macOS 27 menu bar extras.
const STATUS_SLOT: f32 = 30.0;
/// A tray icon's size in the bar (DIP), the same optical size as Aroot's own symbols.
const TRAY_ICON: f32 = 16.0;
/// Letters of the input item (DIP).
const CODE_TEXT: f32 = 9.5;
/// Line weight of every status symbol (DIP): SF Symbols *regular* at the bar's symbol size.
const GLYPH_STROKE: f32 = 1.6;

/// The colour of the battery's charge on a background with text colour `c` and the colours of
/// `st`: yellow while Battery Saver is on, whatever else is true (macOS Low Power Mode), else
/// green while charging and red at 20 % or less.
pub fn charge_colour(p: u8, power: Power, saver: bool, c: D2D1_COLOR_F, st: &Palette) -> D2D1_COLOR_F {
    if saver {
        // The system yellow; a deeper one on a light bar, where that would hardly show (1.5:1 on
        // white).
        if st.dark {
            col(1.0, 0.839, 0.039, 1.0)
        } else {
            col(0.84, 0.62, 0.0, 1.0)
        }
    } else if power == Power::Charging {
        st.green
    } else if p <= 20 {
        st.red
    } else {
        c
    }
}

/// Battery glyph (macOS 27): a 23.5 × 12 DIP body, solid where charged and a translucent track
/// where empty, a nub on the right. On the adapter a bolt is cut out of the charge (and drawn
/// solid over the empty track, so it always reads); the charge has the
/// colour `level` (`charge_colour`; never colour alone, HIG).
/// `fill` = false draws only the silhouette (the text shadow pass).
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_battery(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, x: f32, cy: f32, s: f32, p: u8, power: Power, c: D2D1_COLOR_F, fill: bool, level: D2D1_COLOR_F) {
    let (bw, bh) = (23.5 * s, 12.0 * s);
    let y = (cy - bh / 2.0).round();
    let body = rr(x, y, x + bw, y + bh, 3.9 * s);
    let nub = rr(x + bw + 1.0 * s, cy - 2.3 * s, x + bw + 2.6 * s, cy + 2.3 * s, 0.8 * s);
    let Ok(f) = g_factory(rt) else { return };
    // The bolt, centred in the body.
    let bolt = if power != Power::Battery {
        let (bx, k) = (x + bw / 2.0, bh * 0.86 / 8.0);
        let pts = [(0.7, -4.0), (-2.6, 0.7), (-0.25, 0.7), (-0.7, 4.0), (2.6, -0.7), (0.25, -0.7)];
        f.CreatePathGeometry().ok().and_then(|path| {
            let sink = path.Open().ok()?;
            sink.BeginFigure(pt(bx + pts[0].0 * k, cy + pts[0].1 * k), D2D1_FIGURE_BEGIN_FILLED);
            for &(px, py) in &pts[1..] {
                sink.AddLine(pt(bx + px * k, cy + py * k));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close().ok()?;
            Some(path)
        })
    } else {
        None
    };
    // The body with the bolt cut out (a hole: the wallpaper shows through).
    let shape: Option<ID2D1Geometry> = (|| {
        let rect: ID2D1Geometry = f.CreateRoundedRectangleGeometry(&body).ok()?.cast().ok()?;
        let Some(b) = &bolt else { return Some(rect) };
        let out = f.CreatePathGeometry().ok()?;
        let sink = out.Open().ok()?;
        rect.CombineWithGeometry(b, D2D1_COMBINE_MODE_EXCLUDE, None, 0.05, &sink).ok()?;
        sink.Close().ok()?;
        out.cast().ok()
    })();
    let Some(shape) = shape else { return };
    if !fill {
        // Shadow pass: the silhouette at the shadow's own (faint) alpha.
        brush.SetColor(&with_a(c, c.a * 0.5));
        rt.FillGeometry(&shape, brush, None);
        rt.FillRoundedRectangle(&nub, brush);
        return;
    }
    brush.SetColor(&with_a(c, c.a * 0.4));
    rt.FillRoundedRectangle(&nub, brush);
    // Empty track, then the charge from the left in the body's own shape.
    let edge = x + bw * (p as f32 / 100.0).clamp(0.06, 1.0);
    rt.PushAxisAlignedClip(&rf(edge, y - 1.0, x + bw + 1.0, y + bh + 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
    rt.FillGeometry(&shape, brush, None);
    rt.PopAxisAlignedClip();
    brush.SetColor(&level);
    rt.PushAxisAlignedClip(&rf(x - 1.0, y - 1.0, edge, y + bh + 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
    rt.FillGeometry(&shape, brush, None);
    rt.PopAxisAlignedClip();
    // Over the empty track a hole would hardly show: there the bolt is solid.
    if let Some(b) = &bolt {
        if edge < x + bw {
            brush.SetColor(&c);
            rt.PushAxisAlignedClip(&rf(edge, y - 1.0, x + bw + 1.0, y + bh + 1.0), D2D1_ANTIALIAS_MODE_ALIASED);
            rt.FillGeometry(b, brush, None);
            rt.PopAxisAlignedClip();
        }
    }
    brush.SetColor(&c);
}

/// The overflow chevron, centred on (cx, cy): « (`open` = false: icons hidden) or » (shown).
unsafe fn draw_chevrons(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32, open: bool) {
    let (hw, hh, gap) = (2.9 * s, 4.4 * s, 4.2 * s);
    let dir = if open { 1.0 } else { -1.0 };
    for k in [-0.5f32, 0.5] {
        let tip = cx + k * gap + dir * hw / 2.0;
        let back = tip - dir * hw;
        rt.DrawLine(pt(back, cy - hh), pt(tip, cy), brush, GLYPH_STROKE * s, &g.round);
        rt.DrawLine(pt(tip, cy), pt(back, cy + hh), brush, GLYPH_STROKE * s, &g.round);
    }
}

/// The factory that created `rt` (to build a path geometry inside a draw call).
unsafe fn g_factory(rt: &ID2D1RenderTarget) -> windows::core::Result<ID2D1Factory> {
    rt.GetFactory()
}

#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_wifi(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32, bars: u8, c: D2D1_COLOR_F) {
    let base = cy + 5.5 * s;
    let dim = with_a(c, c.a * 0.30);
    brush.SetColor(if bars > 0 { &c } else { &dim });
    let d = 1.7 * s;
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, base - d * 0.4), radiusX: d, radiusY: d }, brush);
    for (k, r) in [4.6f32, 8.2, 11.8].iter().enumerate() {
        brush.SetColor(if (k as u8) < bars { &c } else { &dim });
        // Wi‑Fi's arcs run a touch heavier than the outlines (as in SF Symbols' `wifi`).
        arc(g, rt, brush, cx, base, r * s, (GLYPH_STROKE + 0.3) * s);
    }
}

/// Joined without internet (SF `wifi.exclamationmark`): faded arcs, open in the middle for a
/// full-strength exclamation mark.
unsafe fn draw_wifi_alert(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32, c: D2D1_COLOR_F) {
    let base = cy + 5.5 * s;
    brush.SetColor(&with_a(c, c.a * 0.30));
    for r in [7.4f32, 11.8] {
        let r = r * s;
        // From 45 degrees to where the mark needs its room.
        let a = (3.6 * s / r).asin();
        for side in [-1.0f32, 1.0] {
            let k = std::f32::consts::FRAC_1_SQRT_2;
            let (from, to) = (pt(cx + side * r * k, base - r * k), pt(cx + side * r * a.sin(), base - r * a.cos()));
            let Ok(path) = g.d2d.CreatePathGeometry() else { return };
            let Ok(sink) = path.Open() else { return };
            sink.BeginFigure(from, D2D1_FIGURE_BEGIN_HOLLOW);
            let dir = if side < 0.0 { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE };
            sink.AddArc(&D2D1_ARC_SEGMENT { point: to, size: D2D_SIZE_F { width: r, height: r }, rotationAngle: 0.0, sweepDirection: dir, arcSize: D2D1_ARC_SIZE_SMALL });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            rt.DrawGeometry(&path, brush, (GLYPH_STROKE + 0.3) * s, &g.round);
        }
    }
    brush.SetColor(&c);
    rt.DrawLine(pt(cx, base - 10.8 * s), pt(cx, base - 4.4 * s), brush, (GLYPH_STROKE + 0.4) * s, &g.round);
    let d = 1.3 * s;
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, base - 0.4 * s), radiusX: d, radiusY: d }, brush);
}

/// Location in use (SF `location.fill`): an arrowhead to the upper right.
unsafe fn draw_location(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32) {
    let Ok(path) = g.d2d.CreatePathGeometry() else { return };
    let Ok(sink) = path.Open() else { return };
    let p = |x: f32, y: f32| pt(cx + x * s, cy + y * s);
    sink.BeginFigure(p(4.6, -4.6), D2D1_FIGURE_BEGIN_FILLED);
    for (x, y) in [(0.7, 4.6), (-0.5, 0.5), (-4.6, -0.7)] {
        sink.AddLine(p(x, y));
    }
    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    if sink.Close().is_ok() {
        rt.FillGeometry(&path, brush, None);
        rt.DrawGeometry(&path, brush, 1.0 * s, &g.round);
    }
}

/// The wired-network glyph of the macOS menu bar (Ethernet: ‹•••›), centred on (cx, cy).
/// Without internet the dots fade like unlit Wi‑Fi arcs.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_ethernet(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32, online: bool, c: D2D1_COLOR_F) {
    let (w, h) = (3.6 * s, 4.6 * s);
    let sw = GLYPH_STROKE * s;
    for side in [-1.0f32, 1.0] {
        let tip = cx + side * 9.2 * s;
        let back = tip - side * w;
        rt.DrawLine(pt(back, cy - h), pt(tip, cy), brush, sw, &g.round);
        rt.DrawLine(pt(tip, cy), pt(back, cy + h), brush, sw, &g.round);
    }
    let dim = with_a(c, c.a * 0.30);
    brush.SetColor(if online { &c } else { &dim });
    let r = 1.25 * s;
    for k in [-1.0f32, 0.0, 1.0] {
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx + k * 3.3 * s, cy), radiusX: r, radiusY: r }, brush);
    }
    brush.SetColor(&c);
}

unsafe fn draw_search(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, x: f32, cy: f32, s: f32) {
    let r = 5.2 * s;
    let (cx, ccy) = (x + 7.6 * s, cy - 1.2 * s);
    rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, ccy), radiusX: r, radiusY: r }, brush, GLYPH_STROKE * s, None);
    let k = std::f32::consts::FRAC_1_SQRT_2;
    rt.DrawLine(pt(cx + r * k, ccy + r * k), pt(cx + r * k + 4.4 * s, ccy + r * k + 4.4 * s), brush, (GLYPH_STROKE + 0.3) * s, &g.round);
}

/// The Focus symbol (SF `moon.fill`): a crescent, its opening to the upper right.
unsafe fn draw_moon(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, cx: f32, cy: f32, s: f32) {
    let r = 7.0 * s;
    let disc = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
    let bite = D2D1_ELLIPSE { point: pt(cx + 4.6 * s, cy - 3.4 * s), radiusX: 5.9 * s, radiusY: 5.9 * s };
    let shape: Option<ID2D1PathGeometry> = (|| {
        let a = g.d2d.CreateEllipseGeometry(&disc).ok()?;
        let b = g.d2d.CreateEllipseGeometry(&bite).ok()?;
        let out = g.d2d.CreatePathGeometry().ok()?;
        let sink = out.Open().ok()?;
        a.CombineWithGeometry(&b, D2D1_COMBINE_MODE_EXCLUDE, None, 0.05, &sink).ok()?;
        sink.Close().ok()?;
        Some(out)
    })();
    if let Some(m) = shape {
        rt.FillGeometry(&m, brush, None);
    }
}

unsafe fn draw_control_center(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, x: f32, cy: f32, s: f32) {
    // Two stacked capsule switches (the Control Center icon).
    let (w, h) = (17.0 * s, 6.6 * s);
    let gap = 1.8 * s;
    let t1 = cy - gap / 2.0 - h;
    let t2 = cy + gap / 2.0;
    // Outlines a little lighter than the other symbols: two capsules this small would close up.
    let sw = ((GLYPH_STROKE - 0.3) * s).max(1.0);
    let o = sw / 2.0;
    let k = h / 2.0 - sw - 0.9 * s;
    rt.DrawRoundedRectangle(&rr(x + o, t1 + o, x + w - o, t1 + h - o, h / 2.0 - o), brush, sw, None);
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x + h / 2.0, t1 + h / 2.0), radiusX: k, radiusY: k }, brush);
    rt.DrawRoundedRectangle(&rr(x + o, t2 + o, x + w - o, t2 + h - o, h / 2.0 - o), brush, sw, None);
    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x + w - h / 2.0, t2 + h / 2.0), radiusX: k, radiusY: k }, brush);
}

/// A ±45° arc above the point (cx, cy).
unsafe fn arc(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, cx: f32, cy: f32, r: f32, width: f32) {
    let Ok(path) = g.d2d.CreatePathGeometry() else { return };
    let Ok(sink) = path.Open() else { return };
    let k = std::f32::consts::FRAC_1_SQRT_2;
    sink.BeginFigure(pt(cx - r * k, cy - r * k), D2D1_FIGURE_BEGIN_HOLLOW);
    sink.AddArc(&D2D1_ARC_SEGMENT {
        point: pt(cx + r * k, cy - r * k),
        size: D2D_SIZE_F { width: r, height: r },
        rotationAngle: 0.0,
        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
        arcSize: D2D1_ARC_SIZE_SMALL,
    });
    sink.EndFigure(D2D1_FIGURE_END_OPEN);
    let _ = sink.Close();
    rt.DrawGeometry(&path, brush, width, &g.round);
}

/// "Sat 28 Nov  19:00": day and month names in Windows' display language (as macOS: an English
/// Windows keeps English names), time in the user's regional format (12 or 24 hours).
pub fn clock_text() -> String {
    let mut t = [0u16; 32];
    unsafe {
        GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, None, PCWSTR::null(), Some(&mut t));
    }
    format!("{}  {}", crate::system::locale::clock_date(), from_wide(&t))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_reach_only_the_bar_of_their_display() {
        // The bars of a 1080p display and of a 200 % one to its right, 297 px higher.
        let (main, other) = ([0, 0, 1920, 24], [1920, -297, 4480, -249]);
        let w = |l, t, r, b| RECT { left: l, top: t, right: r, bottom: b };
        assert!(reaches(&w(0, 24, 1920, 1080), main) && !reaches(&w(0, 24, 1920, 1080), other));
        assert!(reaches(&w(1920, -249, 4480, 1303), other) && !reaches(&w(1920, -249, 4480, 1303), main));
        assert!(!reaches(&w(100, 300, 900, 900), main), "floating below it");
        assert!(reaches(&w(1000, -200, 3000, 900), main), "dragged across both");
    }

    #[test]
    fn a_dimmed_bar_stays_readable() {
        assert_eq!(dim_strength(1.0, false), 1.0);
        assert_eq!(dim_strength(0.0, false), 0.5);
        assert!(dim_strength(0.0, true) > dim_strength(0.0, false), "contrast themes keep more");
        assert_eq!(dim_strength(1.2, true), 1.0);
    }
}
