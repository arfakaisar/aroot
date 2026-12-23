//! System Settings (macOS Tahoe layout, ADR-023): one window for Aroot's own settings and the
//! Windows settings that have a per-user API.
//!
//! - A normal top-level window with the Windows caption (close button only, its colour the
//!   window's background), a sidebar flush to the window on the left (search field, grouped
//!   panes with coloured symbol tiles), the pane on the right: a ‹ | › capsule and the pane's
//!   title (hidden while a hero shows it), then inset cards of rows (label left, control right).
//! - Search filters the sidebar to the panes whose title, keywords or rows match, opens the
//!   first one and marks the matching rows.
//! - Every control applies at once: no OK / Apply / Cancel. Sliders preview live while dragging
//!   and save on release. Rows marked ↗ open Windows' own page.
//! - Software Direct2D like every other Aroot surface (no GPU). Created when opened, destroyed
//!   when closed; the Windows values are read when a pane opens and kept current only while it
//!   is open (`live.rs`). Never shown while a game is in front.
//! - It opens on the display in use, its height follows the display it is on (and the user's
//!   own drag of the top or bottom edge), and it changes scale in place (`rescale`).

pub mod catalog;
mod gallery; // the widget gallery's cards (Settings > Widgets)
pub mod live;
pub mod model;
pub mod panes;
pub(crate) mod pictures; // the drawn pictures to pick from (Appearance, icon styles)
#[cfg(all(test, aroot_dev))]
mod tests;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use catalog::Pane;
pub use live::Live;
pub use model::Act;
use model::{Block, Ctl, Pics, Row};

use crate::config::{Accent, Config, DeskKind, DeskSize};
use crate::ui::gfx::*;
use crate::ui::textsize;
use crate::ui::widgets::fx::{self, Fx};
use crate::ui::widgets::{self as wg, segmented, slider};

/// Not in the `windows` crate's WindowsAndMessaging (as in app.rs).
pub use crate::ui::widgets::WM_MOUSELEAVE;

/// A frame of the switch animation: one-shot, re-armed by `paint` while a knob still moves.
const ANIM_TIMER: usize = 0x5345;
const FRAME_MS: u32 = 16;

// Geometry (DIP), measured against macOS Tahoe System Settings.
const WIN_W: f32 = 780.0;
const WIN_H: f32 = 640.0;
/// The lowest the window gets, and the room it leaves on its display.
const MIN_H: f32 = 360.0;
const ROOM_H: f32 = 120.0;
/// The sidebar column (the floating panel sits inside it with an 8 DIP margin).
const SIDE_W: f32 = 215.0;
const SIDE_ROW: f32 = 28.0;
const SIDE_TOP: f32 = 56.0;
const SIDE_GAP: f32 = 10.0;
const TOOLBAR_H: f32 = 52.0;
const ROW_H: f32 = 36.0;
/// A row led by a coloured symbol tile (General's list): taller, as measured on macOS 27
/// (row pitch 1.38× the sidebar's 28).
const ROW_TILE_H: f32 = 40.0;
const ROW_NOTE_H: f32 = 50.0;
const CARD_RADIUS: f32 = crate::ui::radii::SETTINGS_GROUP;
/// Between two cards (macOS 27 General: ≈7–10 pt between single-row cards).
const GROUP_GAP: f32 = 12.0;
/// Extra room above a group's heading.
const HEAD_GAP: f32 = 8.0;
/// The back / forward capsule in the toolbar: one half's width, its height.
const NAV_W: f32 = 29.0;
const NAV_H: f32 = 30.0;
/// Tahoe's mini switch in a form: the iOS 26 proportions (track ≈ 2.2 : 1, a capsule knob).
pub(crate) const SWITCH_W: f32 = 40.0;
pub(crate) const SWITCH_H: f32 = 18.0;

/// Accent swatches: diameter and gap (DIP).
pub(crate) const SWATCH_D: f32 = 18.0;
const SWATCH_GAP: f32 = 7.0;
pub(crate) const SWATCHES_W: f32 = SWATCH_D * 9.0 + SWATCH_GAP * 8.0;
/// Picture choices (Appearance, Icon style): thumbnail size, gap, the name under each, the row.
const PIC_W: f32 = 66.0;
const PIC_H: f32 = 44.0;
const PIC_GAP: f32 = 14.0;
const PIC_LABEL: f32 = 20.0;
const PIC_ROW_H: f32 = 92.0;
/// The Liquid Glass preview card (DIP): its size and the picture inside it.
const GLASS_W: f32 = 320.0;
const GLASS_H: f32 = 214.0;
const GLASS_PAD: f32 = 8.0;
const PHOTO_H: f32 = 148.0;

/// A control laid out on the pane.
#[derive(Clone, Debug, PartialEq)]
enum K {
    Switch(bool, bool),
    Seg(Vec<&'static str>, usize),
    Slider(f32, bool),
    Popup(Vec<String>, usize, bool),
    /// label, enabled, prominent
    Push(String, bool, bool),
    Swatches(usize),
    /// Pictures to pick from, their names under them: what they show, the selected one.
    Pictures(Pics, usize),
    /// The whole row is the control (chevron, ↗, list choice).
    Whole,
    /// The inline password field.
    Field(&'static str),
    Chip(String),
    /// The Liquid Glass preview card (never hit or focused).
    Preview,
    /// The gallery: a widget's preview (on the desktop in this size?), and the − on it.
    /// How many of that size are on the desktop.
    Widget(DeskKind, DeskSize, usize),
    Minus,
}

#[derive(Clone, Debug)]
struct Widget {
    r: D2D_RECT_F,
    k: K,
    act: Act,
}

/// Text styles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ts {
    Body,
    Note,
    Head,
    Value,
    HeroTitle,
    HeroText,
    Center,
}

/// Symbol styles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Gs {
    Row,
    Dim,
    Accent,
}

/// Where a layout puts the window.
enum Place {
    /// Where it is.
    Keep,
    /// In the middle of its display.
    Center,
    /// Where Windows suggests, the pointer kept over the same part of the title bar.
    At(RECT, Option<POINT>),
}

/// What the app gets back from a mouse or key event.
pub enum Outcome {
    None,
    /// `final` = false while a slider is being dragged (live preview), true on release.
    Set(Act, bool),
    /// Another pane was opened: the one that was left (its watchers stop).
    Pane(Pane),
    /// The search changed what is shown: lay out again.
    Relayout,
    Close,
    /// A pop-up button: show its choices at `at` (screen); the pick is `act.with_index(k)`.
    Popup { items: Vec<String>, sel: usize, at: POINT, act: Act },
}

thread_local! {
    /// The height the user gave the window (layout DIP), until Aroot quits: System Settings
    /// opens again as tall as it was left (macOS).
    static LAST_H: std::cell::Cell<f32> = const { std::cell::Cell::new(WIN_H) };
}

/// The window's client height (px) on a display `mon_h` px high: what is wanted (layout DIP),
/// with room left around it.
fn fit_h(want: f32, mon_h: f32, s: f32) -> f32 {
    (want * s).min(mon_h - ROOM_H * s).max(MIN_H * s).round()
}

/// Where a window `w` px wide goes when Windows suggests `at` for it: the pointer that drags it
/// stays over the same part of the title bar, though our width isn't the suggested one (Windows'
/// text size may grow less on another display).
fn place_in(at: &RECT, w: i32, pointer: Option<POINT>) -> (i32, i32) {
    let aw = at.right - at.left;
    match pointer {
        Some(p) if aw > 0 && w != aw && p.x >= at.left && p.x < at.right => {
            let part = (p.x - at.left) as f32 / aw as f32;
            (p.x - (part * w as f32).round() as i32, at.top)
        }
        _ => (at.left, at.top),
    }
}

/// Which control a widget is, wherever a layout puts it: its action, its row's title and a
/// chip's own name.
#[derive(Clone, Debug, PartialEq)]
struct Id {
    i: usize,
    act: Act,
    title: String,
    chip: String,
}

/// Is `b` the control `a` was? Actions that carry a place in a list (a Wi-Fi network, a game)
/// are told apart by their names, the others by the action.
fn same_control(a: &Id, b: &Id) -> bool {
    if a.act.in_list() {
        std::mem::discriminant(&a.act) == std::mem::discriminant(&b.act) && a.title == b.title && a.chip == b.chip
    } else {
        a.act.same(b.act)
    }
}

/// `was` among the controls there are now: at its old place, else by its name, else the only
/// one with its action.
fn find_again(was: &Id, now: &[Id]) -> Option<usize> {
    let fits: Vec<&Id> = now.iter().filter(|n| same_control(was, n)).collect();
    fits.iter()
        .find(|n| n.i == was.i && n.title == was.title)
        .or_else(|| fits.iter().find(|n| n.title == was.title && n.chip == was.chip))
        .or_else(|| fits.first().filter(|_| fits.len() == 1))
        .map(|n| n.i)
}

/// The text and symbol formats of one scale (`Settings::set_scale` makes them all again).
struct Fonts {
    fmt: IDWriteTextFormat,
    fmt_note: IDWriteTextFormat,
    fmt_head: IDWriteTextFormat,
    fmt_title: IDWriteTextFormat,
    fmt_hero: IDWriteTextFormat,
    fmt_hero_text: IDWriteTextFormat,
    fmt_seg: IDWriteTextFormat,
    fmt_center: IDWriteTextFormat,
    /// The selected picture's name (macOS: bold).
    fmt_center_sel: IDWriteTextFormat,
    fmt_card_title: IDWriteTextFormat,
    icon_tile: IDWriteTextFormat,
    /// The symbol in the icon-style pictures.
    icon_pic: IDWriteTextFormat,
    icon_row: IDWriteTextFormat,
    icon_hero: IDWriteTextFormat,
    icon_small: IDWriteTextFormat,
    /// The toolbar's back / forward chevrons.
    icon_nav: IDWriteTextFormat,
}

impl Fonts {
    fn new(g: &Gfx, s: f32) -> windows::core::Result<Fonts> {
        let f = Fonts {
            fmt: g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_note: g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_head: g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            fmt_title: g.text_format(15.0 * s, DWRITE_FONT_WEIGHT_BOLD)?,
            fmt_hero: g.text_format_scaled(20.0 * s, s, DWRITE_FONT_WEIGHT_BOLD)?,
            fmt_hero_text: g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_seg: g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_center: g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_center_sel: g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            fmt_card_title: g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            icon_tile: g.icon_format((12.0 * s).round())?,
            icon_pic: g.icon_format((15.0 * s).round())?,
            icon_row: g.icon_format((15.0 * s).round())?,
            icon_hero: g.icon_format((32.0 * s).round())?,
            icon_small: g.icon_format((12.0 * s).round())?,
            icon_nav: g.icon_format((13.0 * s).round())?,
        };
        let center = |f: &IDWriteTextFormat| unsafe {
            let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        };
        center(&f.fmt_seg);
        center(&f.fmt_center);
        center(&f.fmt_center_sel);
        center(&f.fmt_hero);
        center(&f.fmt_hero_text);
        unsafe {
            let _ = f.fmt_hero_text.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = f.fmt_hero_text.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let _ = f.fmt_note.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            let _ = f.icon_small.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.icon_nav.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
        Ok(f)
    }
}

pub struct Settings {
    pub hwnd: HWND,
    surf: Surface,
    pub pane: Pane,
    /// Panes to go back to (the back button).
    history: Vec<Pane>,
    /// Panes gone back from (the forward button); a new pane clears them (a browser's rule).
    forward: Vec<Pane>,
    pub live: Live,
    /// The layout's scale: the display's (`dpi_s`) times Windows' text size.
    s: f32,
    pub dpi_s: f32,
    w: f32,
    h: f32,
    scroll: f32,
    content_h: f32,
    /// The bottom of the pane's hero title (content y): the toolbar shows the pane's name only
    /// once it has scrolled under the toolbar (macOS 27).
    hero_title: Option<f32>,
    side_scroll: f32,
    side_h: f32,
    widgets: Vec<Widget>,
    texts: Vec<(D2D_RECT_F, String, Ts)>,
    glyphs: Vec<(D2D_RECT_F, char, Gs, f32)>,
    tiles: Vec<(D2D_RECT_F, char, catalog::tint::Rgb)>,
    cards: Vec<D2D_RECT_F>,
    seps: Vec<(f32, f32, f32)>,
    meters: Vec<(D2D_RECT_F, f32)>,
    spinners: Vec<(f32, f32)>,
    /// Rows that match the search (marked).
    marks: Vec<D2D_RECT_F>,
    /// Row rects of whole-row controls (hover highlight), by widget index.
    rows: Vec<(usize, D2D_RECT_F)>,
    /// The title of the row each widget is in (by widget index; empty outside rows).
    wtitle: Vec<String>,
    /// The sidebar as laid out: (pane, row rect in sidebar coordinates).
    side: Vec<(Pane, D2D_RECT_F)>,
    /// Search text, and whether the field has the keyboard.
    search: String,
    search_focus: bool,
    /// Panes the search found (sidebar), when searching, and the query they were found for.
    found: Vec<Pane>,
    found_for: String,
    /// Scroll to the first marked row at the next layout.
    reveal_mark: bool,
    /// Scroll the sidebar so the selected pane shows (opened or moved to from elsewhere).
    reveal_side: bool,
    /// The Wi‑Fi network whose password field is open, and the text typed into it.
    pub pw_for: Option<String>,
    /// The adapter (LUID) whose manual DNS field is open (it shares the field's text).
    pub dns_for: Option<u64>,
    password: String,
    field_focus: bool,
    hover: Option<usize>,
    hover_side: Option<usize>,
    drag: Option<usize>,
    drag_x: f32,
    focus: Option<usize>,
    press: Option<usize>,
    /// What the pressed widget was (its action and row title): a layout that moves another
    /// control to its index (a Wi-Fi list sorted again) lets the press go.
    press_id: Option<(Act, String)>,
    /// A slider drag ended by a layout (another pane, a search jump): its last value, still to
    /// be applied and saved like a release (`take_dropped`).
    dropped: Option<Act>,
    held: Option<(u16, bool)>,
    tracking: bool,
    laid_pane: Option<Pane>,
    /// The page as last laid out: a refresh that builds the same page lays out nothing, and a
    /// slider drag's frame that only moves that slider redraws only its row.
    blocks: Vec<Block>,
    /// Slider rows with a note under the title: (widget index, its note in `texts`).
    slider_notes: Vec<(usize, usize)>,
    /// The window's outer size as last set, and the caption's (dark, colour) as last set.
    placed: Option<(i32, i32)>,
    /// The height wanted (layout DIP): the default, or what the user dragged the window to.
    want_h: f32,
    /// The pointer (client px) while it is over the window: a layout or a scroll finds the
    /// hovered control again.
    mouse: Option<(f32, f32)>,
    /// Delete on a chip moves the focus by place (to the next chip), not along with its control.
    focus_stays: bool,
    /// The control just clicked: it isn't previewed until the pointer has left it.
    quiet: Option<Act>,
    /// The hovered option the desktop shows right now (`App::settings_hover`).
    shown: Option<Act>,
    frame: Option<(bool, u32)>,
    /// The palette values this window draws with outside the preview card, and the card's.
    chrome: Vec<f32>,
    card_look: [f32; 3],
    /// The Liquid Glass preview's picture as a bitmap of this window's target, by what it shows.
    card_bmp: std::cell::RefCell<Option<(crate::ui::glasscard::CardKey, ID2D1Bitmap)>>,
    /// The widget gallery's previews, likewise.
    widget_bmps: gallery::Cache,
    f: Fonts,
    fx: Vec<(Act, Fx)>,
    clock: crate::ui::motion::Clock,
}

/// `ANIM_TIMER` fired: repaint (WM_PAINT draws the next frame).
unsafe extern "system" fn anim_tick(h: HWND, _msg: u32, id: usize, _time: u32) {
    let _ = KillTimer(Some(h), id);
    let _ = InvalidateRect(Some(h), None, false);
}

fn utf16(t: &str) -> Vec<u16> {
    t.encode_utf16().collect()
}

/// The swatch `k`'s circle inside the swatch row `r`.
pub(crate) fn swatch_rect(r: &D2D_RECT_F, k: usize, s: f32) -> D2D_RECT_F {
    let x = r.left + k as f32 * (SWATCH_D + SWATCH_GAP) * s;
    rf(x, r.top, x + SWATCH_D * s, r.top + SWATCH_D * s)
}

/// Picture `k`'s thumbnail inside the pictures strip `r` (its name goes under it).
pub(crate) fn pic_rect(r: &D2D_RECT_F, k: usize, s: f32) -> D2D_RECT_F {
    let x = r.left + k as f32 * (PIC_W + PIC_GAP) * s;
    rf(x.round(), r.top, (x + PIC_W * s).round(), (r.top + PIC_H * s).round())
}

/// The width of a strip of `n` pictures (DIP).
pub(crate) fn pics_width(n: usize) -> f32 {
    n as f32 * (PIC_W + PIC_GAP) - PIC_GAP
}

/// The picture under `x` (the nearest one) of `n`.
pub(crate) fn pic_at(r: &D2D_RECT_F, n: usize, x: f32, s: f32) -> usize {
    (((x - r.left + PIC_GAP * s / 2.0) / ((PIC_W + PIC_GAP) * s)).floor().max(0.0) as usize).min(n.saturating_sub(1))
}

/// The swatch under `x` (the nearest one).
pub(crate) fn swatch_at(r: &D2D_RECT_F, x: f32, s: f32) -> usize {
    (((x - r.left + SWATCH_GAP * s / 2.0) / ((SWATCH_D + SWATCH_GAP) * s)).floor().max(0.0) as usize).min(8)
}

/// Window background, card and line colours.
pub(crate) struct Colors {
    pub(crate) bg: D2D1_COLOR_F,
    pub(crate) card: D2D1_COLOR_F,
    pub(crate) card_edge: D2D1_COLOR_F,
    pub(crate) line: D2D1_COLOR_F,
    pub(crate) control: D2D1_COLOR_F,
    pub(crate) raised: D2D1_COLOR_F,
    side: D2D1_COLOR_F,
}

pub(crate) fn colors(pal: &Palette) -> Colors {
    if pal.hc {
        let o = pal.opaque.unwrap_or(pal.glass);
        return Colors { bg: o, card: o, card_edge: pal.text, line: pal.text3, control: pal.control, raised: o, side: o };
    }
    if pal.dark {
        Colors {
            bg: col(0.118, 0.118, 0.125, 1.0),
            card: col(1.0, 1.0, 1.0, 0.055),
            card_edge: col(1.0, 1.0, 1.0, 0.06),
            line: col(1.0, 1.0, 1.0, 0.08),
            control: col(1.0, 1.0, 1.0, 0.10),
            raised: col(0.42, 0.42, 0.44, 1.0),
            // The flush sidebar is the window's own surface (it continues the caption above it).
            side: col(0.118, 0.118, 0.125, 1.0),
        }
    } else {
        // macOS 26/27 light: a near-white window, the grouped cards a faint grey fill on it
        // (macOS 27 General: the cards differ from the window by < 3 % luminance), not white
        // cards on grey (iOS's grouped look).
        Colors {
            bg: col(0.972, 0.972, 0.976, 1.0),
            card: col(0.0, 0.0, 0.0, 0.034),
            card_edge: col(0.0, 0.0, 0.0, 0.035),
            line: col(0.0, 0.0, 0.0, 0.075),
            control: col(0.0, 0.0, 0.0, 0.065),
            raised: col(1.0, 1.0, 1.0, 1.0),
            side: col(0.972, 0.972, 0.976, 1.0),
        }
    }
}

/// The palette values the window draws with, the preview card's glass aside (a tint step
/// changes those alone).
fn chrome_key(pal: &Palette) -> Vec<f32> {
    let mut k = vec![pal.dark as u8 as f32, pal.hc as u8 as f32];
    let opaque = pal.opaque.unwrap_or(col(-1.0, -1.0, -1.0, -1.0));
    let glass = if pal.hc { pal.glass } else { col(0.0, 0.0, 0.0, 0.0) };
    for c in [opaque, glass, pal.text, pal.text2, pal.text3, pal.accent, pal.on_accent, pal.red, pal.control, pal.fill, pal.hover, pal.on_fill, pal.track] {
        k.extend([c.r, c.g, c.b, c.a]);
    }
    k
}

fn inflate(r: &D2D_RECT_F, dx: f32, dy: f32) -> D2D_RECT_F {
    rf(r.left - dx, r.top - dy, r.right + dx, r.bottom + dy)
}

fn meets(a: &D2D_RECT_F, b: &D2D_RECT_F) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

impl Settings {
    /// Create the window (hidden) on `pane`; `refresh` lays it out and places it (on the primary
    /// display).
    #[cfg(aroot_dev)]
    pub fn open(g: &Gfx, pane: Pane, s: f32, _dark: bool) -> windows::core::Result<Settings> {
        Self::open_on(g, pane, s, textsize::monitor_at(POINT { x: 0, y: 0 }))
    }

    /// `open` for display `mon` (scale `s`), which decides how far Windows' text size may enlarge
    /// the window.
    pub fn open_on(g: &Gfx, pane: Pane, s: f32, mon: RECT) -> windows::core::Result<Settings> {
        let hinst = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? };
        // (The sizing border: the height can be dragged, `hit_frame` and `limits` keep the width.)
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME;
        let hwnd = unsafe { CreateWindowExW(WINDOW_EX_STYLE(0), crate::app::MAIN_CLASS, w!("System Settings"), style, mon.left + 40, mon.top + 40, 100, 100, None, None, Some(hinst.into()), None)? };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, crate::app::ROLE_SETTINGS);
        }
        // No surface or fonts: the hidden window goes again instead of staying for good.
        let mut st = Self::build(g, hwnd, pane, s * Self::zoom(s, &mon)).inspect_err(|_| unsafe {
            let _ = DestroyWindow(hwnd);
        })?;
        st.dpi_s = s;
        Ok(st)
    }

    /// How far Windows' text size enlarges the window on display `mon` of scale `s`.
    /// (The window with a margin; its height may shrink to 360 DIP + 120 around it.)
    fn zoom(s: f32, mon: &RECT) -> f32 {
        textsize::zoom(s, textsize::size(mon), (WIN_W + 20.0, MIN_H + ROOM_H))
    }

    /// The window is on a display of another scale now, or Windows' text size changed: every
    /// size, text format and picture is made again in this same window, at `at` (screen px).
    /// What the user was doing stays: pane, scroll, search, typed text, focus, a drag.
    /// `pointer`: the title bar is being dragged by it.
    pub fn rescale(&mut self, g: &Gfx, cfg: &Config, dpi_s: f32, mon: RECT, at: RECT, pointer: Option<POINT>) -> windows::core::Result<()> {
        let s = dpi_s * Self::zoom(dpi_s, &mon);
        if s != self.s {
            self.f = Fonts::new(g, s)?;
            let k = s / self.s;
            self.scroll *= k;
            self.side_scroll *= k;
            self.drag_x *= k;
            self.s = s;
            self.mouse = None;
            *self.card_bmp.borrow_mut() = None;
            self.widget_bmps = Default::default();
        }
        self.dpi_s = dpi_s;
        // Nothing laid out so far counts.
        self.w = 0.0;
        self.placed = None;
        self.lay_out(g, cfg, mon, Place::At(at, pointer));
        Ok(())
    }

    /// Would display `mon` lay the window out at another size (scale and text size)?
    pub fn outgrown(&self, dpi_s: f32, mon: &RECT) -> bool {
        (dpi_s * Self::zoom(dpi_s, mon) - self.s).abs() > 0.001 || dpi_s != self.dpi_s
    }

    /// WM_NCHITTEST: only the top and bottom edges resize (macOS System Settings).
    pub fn hit_frame(hit: u32) -> u32 {
        match hit {
            HTLEFT | HTRIGHT => HTBORDER,
            HTTOPLEFT | HTTOPRIGHT => HTTOP,
            HTBOTTOMLEFT | HTBOTTOMRIGHT => HTBOTTOM,
            h => h,
        }
    }

    /// WM_GETMINMAXINFO: the width stays, the height goes from the lowest to what the display has.
    pub fn limits(&self, mm: &mut MINMAXINFO, mon: &RECT) {
        let mon_h = (mon.bottom - mon.top) as f32;
        let (w, lo) = self.outer(fit_h(0.0, mon_h, self.s));
        let (_, hi) = self.outer(fit_h(f32::MAX / 1.0e6, mon_h, self.s));
        mm.ptMinTrackSize = POINT { x: w, y: lo };
        mm.ptMaxTrackSize = POINT { x: w, y: hi };
    }

    /// WM_SIZE from the user's drag of an edge: the client height is `h` px now.
    pub fn user_sized(&mut self, h: i32) {
        let h = h as f32;
        if h < 1.0 || h == self.h || self.w < 1.0 {
            return;
        }
        self.h = h;
        self.want_h = h / self.s;
        LAST_H.with(|l| l.set(self.want_h));
        self.placed = Some(self.outer(h));
        self.scroll = self.scroll.clamp(0.0, (self.content_h - h).max(0.0));
        self.side_scroll = self.side_scroll.clamp(0.0, (self.side_h - h).max(0.0));
        let _ = self.surf.resize(self.w as i32, h as i32);
        self.invalidate();
    }

    /// The outer size of a window whose client area is `h` px high (its width is fixed).
    fn outer(&self, h: f32) -> (i32, i32) {
        unsafe {
            let style = WINDOW_STYLE(GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32);
            let mut r = RECT { left: 0, top: 0, right: (WIN_W * self.s).floor() as i32, bottom: h as i32 };
            let _ = windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), (96.0 * self.dpi_s).round() as u32);
            (r.right - r.left, r.bottom - r.top)
        }
    }

    fn build(g: &Gfx, hwnd: HWND, pane: Pane, s: f32) -> windows::core::Result<Settings> {
        let st = Settings {
            hwnd,
            surf: Surface::new(g, 1, 1)?,
            pane,
            history: Vec::new(),
            forward: Vec::new(),
            live: Live::default(),
            s,
            dpi_s: s,
            w: WIN_W * s,
            h: WIN_H * s,
            scroll: 0.0,
            content_h: 0.0,
            hero_title: None,
            side_scroll: 0.0,
            side_h: 0.0,
            widgets: Vec::new(),
            texts: Vec::new(),
            glyphs: Vec::new(),
            tiles: Vec::new(),
            cards: Vec::new(),
            seps: Vec::new(),
            meters: Vec::new(),
            spinners: Vec::new(),
            marks: Vec::new(),
            rows: Vec::new(),
            wtitle: Vec::new(),
            side: Vec::new(),
            search: String::new(),
            search_focus: false,
            found: Vec::new(),
            found_for: String::new(),
            reveal_mark: false,
            reveal_side: true,
            pw_for: None,
            dns_for: None,
            password: String::new(),
            field_focus: false,
            hover: None,
            hover_side: None,
            drag: None,
            drag_x: 0.0,
            focus: None,
            press: None,
            press_id: None,
            dropped: None,
            held: None,
            tracking: false,
            laid_pane: None,
            blocks: Vec::new(),
            slider_notes: Vec::new(),
            placed: None,
            want_h: LAST_H.with(|h| h.get()),
            mouse: None,
            focus_stays: false,
            quiet: None,
            shown: None,
            frame: None,
            chrome: Vec::new(),
            card_look: [0.0; 3],
            card_bmp: std::cell::RefCell::new(None),
            widget_bmps: Default::default(),
            f: Fonts::new(g, s)?,
            fx: Vec::new(),
            clock: crate::ui::motion::Clock::new(),
        };
        Ok(st)
    }

    /// The caption follows the theme: dark mode and the window's own background colour, so the
    /// caption and the toolbar read as one (Tahoe's unified toolbar).
    /// Also notes what the palette changes on the pane: the whole window, or (a glass tint
    /// step) only the preview card, is drawn again.
    pub fn set_frame(&mut self, pal: &Palette) {
        let c = colors(pal).bg;
        let cr = ((c.r * 255.0).round() as u32) | (((c.g * 255.0).round() as u32) << 8) | (((c.b * 255.0).round() as u32) << 16);
        if self.frame != Some((pal.dark, cr)) {
            self.frame = Some((pal.dark, cr));
            unsafe {
                let d: BOOL = pal.dark.into();
                let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &d as *const _ as *const _, 4);
                let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_CAPTION_COLOR, &cr as *const _ as *const _, 4);
            }
        }
        let chrome = chrome_key(pal);
        if chrome != self.chrome {
            self.chrome = chrome;
            self.invalidate();
        }
        let card = [pal.contour, pal.rim, pal.rim_fill];
        if card != self.card_look {
            self.card_look = card;
            self.invalidate_card();
        }
    }

    /// The preview card (with its shadow) needs drawing again.
    fn invalidate_card(&self) {
        let s = self.s;
        if let Some(w) = self.widgets.iter().find(|w| matches!(w.k, K::Preview)) {
            self.invalidate_content(&inflate(&w.r, 20.0 * s, 20.0 * s));
        }
    }

    /// Content rect `r` (scrolled coordinates) needs drawing again.
    fn invalidate_content(&self, r: &D2D_RECT_F) {
        let y = r.top - self.scroll;
        let b = r.bottom - self.scroll;
        if b < 0.0 || y > self.h {
            return;
        }
        let rc = RECT { left: r.left.floor() as i32, top: y.floor() as i32, right: r.right.ceil() as i32, bottom: b.ceil() as i32 };
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), Some(&rc), false);
        }
    }

    /// Go to `p` (sidebar, a row, the app). Returns the pane that was left.
    pub fn go(&mut self, p: Pane, remember: bool) -> Option<Pane> {
        if p == self.pane {
            return None;
        }
        let old = self.pane;
        if remember {
            self.history.push(old);
            if self.history.len() > 32 {
                self.history.remove(0);
            }
            self.forward.clear();
        }
        self.pane = p;
        self.scroll = 0.0;
        self.reveal_side = true;
        self.close_field();
        Some(old)
    }

    /// The inline field is gone, with what was typed: the keyboard is the window's again.
    fn close_field(&mut self) {
        self.pw_for = None;
        self.dns_for = None;
        self.password.clear();
        self.field_focus = false;
    }

    /// Open the inline field with `text` in it, with the keyboard (manual DNS).
    pub fn set_field(&mut self, text: String) {
        self.password = text;
        self.field_focus = true;
        self.invalidate();
    }

    /// The text typed into the Wi‑Fi password field (cleared).
    pub fn take_password(&mut self) -> String {
        std::mem::take(&mut self.password)
    }

    /// Lay out the current pane for `cfg`, size the window for display `mon` (the one it is on)
    /// and repaint; `center`: put it in the middle of `mon`.
    pub fn refresh(&mut self, g: &Gfx, cfg: &Config, mon: RECT, center: bool) {
        self.lay_out(g, cfg, mon, if center { Place::Center } else { Place::Keep });
    }

    fn lay_out(&mut self, g: &Gfx, cfg: &Config, mon: RECT, place: Place) {
        let s = self.s;
        let h = fit_h(self.want_h, (mon.bottom - mon.top) as f32, s);
        let w = (WIN_W * s).floor();
        let page = panes::build(self.pane, &self.ctx(cfg)).blocks;
        let same_frame = matches!(place, Place::Keep) && h == self.h && w == self.w && self.laid_pane == Some(self.pane) && !self.reveal_mark && !self.reveal_side;
        if same_frame && self.search.trim() == self.found_for && self.side_same() {
            if page == self.blocks {
                // Nothing this pane shows changed (a value of another pane, the same value again).
                return;
            }
            if let Some(dirty) = self.drag_step(g, &page) {
                // A slider drag's frame: only its row (and the preview card it tints) is drawn.
                self.blocks = page;
                for r in &dirty {
                    self.invalidate_content(r);
                }
                return;
            }
        }
        self.h = h;
        self.w = w;
        self.layout(g, cfg, page);
        let _ = self.surf.resize(self.w as i32, self.h as i32);
        let (ww, wh) = self.outer(self.h);
        let at = match place {
            Place::Center => {
                let x = mon.left + ((mon.right - mon.left) - ww) / 2;
                let y = mon.top + ((mon.bottom - mon.top) - wh) / 3;
                Some((x, y.max(mon.top + 40)))
            }
            Place::At(at, pointer) => Some(place_in(&at, ww, pointer)),
            Place::Keep => None,
        };
        unsafe {
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            if let Some((x, y)) = at {
                let _ = SetWindowPos(self.hwnd, None, x, y, ww, wh, flags);
                // A move to a display of another scale may have resized it on the way.
                let mut r = RECT::default();
                if GetWindowRect(self.hwnd, &mut r).is_ok() && (r.right - r.left, r.bottom - r.top) != (ww, wh) {
                    let _ = SetWindowPos(self.hwnd, None, x, y, ww, wh, flags);
                }
            } else if self.placed != Some((ww, wh)) {
                let _ = SetWindowPos(self.hwnd, None, 0, 0, ww, wh, flags | SWP_NOMOVE);
            }
            self.placed = Some((ww, wh));
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    /// The sidebar as laid out still lists the panes that apply (none came or went meanwhile).
    fn side_same(&self) -> bool {
        if !self.search.trim().is_empty() {
            return true;
        }
        let now = catalog::SECTIONS.iter().flat_map(|s| s.iter().copied()).filter(|p| panes::applies(*p, &self.live));
        now.eq(self.side.iter().map(|(p, _)| *p))
    }

    /// One frame of a slider drag: when `page` differs from the laid-out one only in the dragged
    /// slider's value and its row's note, those two are updated in place (no layout) and the
    /// rects to draw again come back. None = something else changed: lay the pane out again.
    fn drag_step(&mut self, g: &Gfx, page: &[Block]) -> Option<Vec<D2D_RECT_F>> {
        let i = self.drag?;
        let w = self.widgets.get(i)?.clone();
        let K::Slider(_, en) = w.k else { return None };
        let title = self.wtitle.get(i)?.clone();
        if page.len() != self.blocks.len() {
            return None;
        }
        // The new value, and the new note (None = the same note).
        let mut found: Option<(f32, Option<String>)> = None;
        for (a, b) in self.blocks.iter().zip(page) {
            if a == b {
                continue;
            }
            match (a, b) {
                (Block::Glass(_), Block::Glass(t)) if matches!(w.act, Act::Glass(_)) && found.is_none() => found = Some((*t, None)),
                (Block::Group { title: ta, rows: ra, foot: fa }, Block::Group { title: tb, rows: rb, foot: fb }) if ta == tb && fa == fb && ra.len() == rb.len() => {
                    for (x, y) in ra.iter().zip(rb) {
                        if x == y {
                            continue;
                        }
                        let (Ctl::Slider(_, ex, wx, ends_x), Ctl::Slider(v, ey, wy, ends_y)) = (&x.ctl, &y.ctl) else { return None };
                        if found.is_some() || x.title != title || !x.act.same(w.act) || ex != ey || ex != &en || wx != wy || ends_x != ends_y || x.note.is_empty() != y.note.is_empty() {
                            return None;
                        }
                        // Nothing else in the row may differ.
                        let mut z = y.clone();
                        z.ctl = x.ctl.clone();
                        z.note = x.note.clone();
                        if z != *x {
                            return None;
                        }
                        found = Some((*v, (x.note != y.note).then(|| y.note.clone())));
                    }
                }
                _ => return None,
            }
        }
        let s = self.s;
        let mut dirty = Vec::new();
        let Some((v, note)) = found else { return Some(dirty) };
        if let Some(n) = note {
            let k = self.slider_notes.iter().find(|(wi, _)| *wi == i).map(|(_, t)| *t)?;
            let (r, ..) = self.texts.get(k)?.clone();
            self.texts[k].1 = fit_text(g, &self.f.fmt_note, &n, r.right - r.left);
            dirty.push(r);
        }
        self.widgets[i].k = K::Slider(v, en);
        // The knob (its shadow and focus ring) reaches past the track's rect.
        dirty.push(inflate(&w.r, 14.0 * s, 8.0 * s));
        if matches!(w.act, Act::Glass(_)) {
            if let Some(c) = self.widgets.iter().find(|w| matches!(w.k, K::Preview)) {
                dirty.push(inflate(&c.r, 20.0 * s, 20.0 * s));
            }
        }
        Some(dirty)
    }

    fn ctx<'a>(&'a self, cfg: &'a Config) -> panes::Ctx<'a> {
        panes::Ctx { cfg, live: &self.live, pw_for: self.pw_for.as_deref(), dns_for: self.dns_for }
    }

    /// The panes the search finds, in sidebar order (sub-pages last).
    fn search_panes(&self, cfg: &Config) -> Vec<Pane> {
        let q = self.search.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let ctx = self.ctx(cfg);
        let order = catalog::SECTIONS.iter().flat_map(|s| s.iter().copied()).chain(catalog::ALL.iter().copied().filter(|p| p.parent().is_some()));
        order
            .filter(|p| panes::applies(*p, &self.live))
            .filter(|p| {
                let head = format!("{} {}", p.title(), p.keywords()).to_lowercase();
                if model::matches(&head, q) {
                    return true;
                }
                panes::build(*p, &ctx).blocks.iter().any(|b| match b {
                    Block::Group { title, rows, .. } => title.as_deref().is_some_and(|t| model::matches(&t.to_lowercase(), q)) || rows.iter().any(|r| model::matches(&r.haystack(), q)),
                    Block::Hero { title, text, .. } => model::matches(&format!("{title} {text}").to_lowercase(), q),
                    Block::Glass(_) => model::matches("liquid glass clear tinted transparency", q),
                    Block::Chips(g) => g.iter().any(|n| model::matches(&n.to_lowercase(), q)),
                    Block::Widget { kind, note, .. } => model::matches(&gallery::haystack(*kind, note), q),
                })
            })
            .collect()
    }

    fn layout(&mut self, g: &Gfx, cfg: &Config, page: Vec<Block>) {
        let s = self.s;
        if self.laid_pane != Some(self.pane) {
            // Another pane: nothing may act on the old pane's widget indices.
            self.laid_pane = Some(self.pane);
            if let Some(a) = self.end_drag() {
                self.dropped = Some(a);
            }
            self.end_press();
            self.hover = None;
            self.focus = None;
        }
        // The controls with the focus and under a drag, to be found again below: a list may
        // come back in another order (Wi-Fi after a scan).
        let focus = self.focus.take().filter(|i| *i < self.widgets.len());
        let focus_id = focus.and_then(|i| self.id_of(i));
        let drag = self.drag.and_then(|i| Some((self.id_of(i)?, self.value_act(i, self.drag_x))));
        self.widgets.clear();
        self.texts.clear();
        self.glyphs.clear();
        self.tiles.clear();
        self.cards.clear();
        self.seps.clear();
        self.meters.clear();
        self.spinners.clear();
        self.marks.clear();
        self.rows.clear();
        self.wtitle.clear();
        self.slider_notes.clear();
        self.side.clear();
        self.hero_title = None;
        // Sidebar. The search builds every pane: not again on each frame of a slider drag.
        let q = self.search.trim().to_string();
        if self.drag.is_none() || q != self.found_for {
            self.found = self.search_panes(cfg);
            self.found_for = q;
        }
        let mut y = SIDE_TOP * s;
        let (sl, sr) = (16.0 * s, (SIDE_W - 14.0) * s);
        if self.search.trim().is_empty() {
            for (k, sec) in catalog::SECTIONS.iter().enumerate() {
                if k > 0 {
                    y += SIDE_GAP * s;
                }
                for p in sec.iter().filter(|p| panes::applies(**p, &self.live)) {
                    self.side.push((*p, rf(sl, y, sr, y + SIDE_ROW * s)));
                    y += SIDE_ROW * s;
                }
            }
        } else {
            for p in &self.found {
                self.side.push((*p, rf(sl, y, sr, y + SIDE_ROW * s)));
                y += SIDE_ROW * s;
            }
        }
        self.side_h = y + 10.0 * s;
        // Content.
        let left = (SIDE_W + 24.0) * s;
        let right = self.w - 24.0 * s;
        self.blocks = page.clone();
        let mut y = (TOOLBAR_H + 6.0) * s;
        let q = self.search.trim().to_string();
        for b in page {
            match b {
                Block::Hero { glyph, tint, title, text } => y = self.lay_hero(g, left, right, y, glyph, tint, &title, &text),
                Block::Group { title, rows, foot } => y = self.lay_group(g, left, right, y, title.as_deref(), rows, foot.as_deref(), &q),
                Block::Glass(t) => y = self.lay_glass(left, right, y, t),
                Block::Chips(games) => y = self.lay_chips(g, left, right, y, &games),
                Block::Widget { kind, note, on, .. } => y = self.lay_widget(g, left, right, y, kind, &note, &on, &q),
            }
            self.wtitle.resize(self.widgets.len(), String::new());
        }
        if !self.widgets.iter().any(|w| matches!(w.k, K::Field(_))) {
            // (Joined, cancelled, or its network is out of reach.)
            self.close_field();
        }
        let bottom = y + 8.0 * s;
        let now: Vec<Id> = (0..self.widgets.len()).filter_map(|i| self.id_of(i)).collect();
        self.focus = if std::mem::take(&mut self.focus_stays) {
            focus.filter(|i| *i < self.widgets.len())
        } else {
            focus_id.and_then(|id| {
                find_again(&id, &now).or_else(|| match id.act {
                    // A gallery widget taken off with its −: the focus goes back to its preview.
                    Act::WidgetRemove(k, size) => find_again(&Id { act: Act::WidgetAdd(k, size), ..id }, &now),
                    _ => None,
                })
            })
        };
        if let Some((id, last)) = drag {
            match find_again(&id, &now) {
                Some(i) => self.drag = Some(i),
                // Its row is gone: the drag ends with the value it had.
                None => {
                    self.end_drag();
                    self.dropped = last;
                }
            }
        }
        if self.press.is_some_and(|i| self.widget_id(i) != self.press_id) {
            self.end_press();
        }
        self.content_h = bottom.ceil();
        let max = (self.content_h - self.h).max(0.0);
        if self.reveal_mark {
            self.reveal_mark = false;
            if let Some(m) = self.marks.first() {
                self.scroll = (m.top - (TOOLBAR_H + 40.0) * s).clamp(0.0, max);
            }
        }
        self.scroll = self.scroll.clamp(0.0, max);
        let side_max = (self.side_h - self.h).max(0.0);
        if std::mem::take(&mut self.reveal_side) {
            let cur = self.pane.parent().unwrap_or(self.pane);
            if let Some((_, r)) = self.side.iter().find(|(p, _)| *p == cur) {
                let pad = SIDE_ROW * s;
                if r.bottom + pad > self.side_scroll + self.h {
                    self.side_scroll = r.bottom + pad - self.h;
                } else if r.top - pad < self.side_scroll + SIDE_TOP * s {
                    self.side_scroll = r.top - pad - SIDE_TOP * s;
                }
            }
        }
        self.side_scroll = self.side_scroll.clamp(0.0, side_max);
        self.rehover();
    }

    /// The control under a pointer that didn't move itself (a layout, a scroll).
    fn rehover(&mut self) {
        if self.drag.is_none() {
            self.hover = self.mouse.and_then(|(x, y)| self.hit(x, y));
        }
    }

    /// What control widget `i` is.
    fn id_of(&self, i: usize) -> Option<Id> {
        let w = self.widgets.get(i)?;
        let chip = if let K::Chip(t) = &w.k { t.clone() } else { String::new() };
        Some(Id { i, act: w.act, title: self.wtitle.get(i).cloned().unwrap_or_default(), chip })
    }

    /// The Dock or glass option under the pointer that only changes how things look, with the
    /// value a click there would set: shown on the desktop until the pointer leaves it. None
    /// while something is pressed or dragged, and on the control just clicked.
    pub fn hover_act(&self) -> Option<Act> {
        if self.drag.is_some() || self.press.is_some() {
            return None;
        }
        let (i, (x, y)) = (self.hover?, self.mouse?);
        let w = self.widgets.get(i)?;
        if self.quiet.is_some_and(|q| q.same(w.act)) {
            return None;
        }
        match (&w.k, w.act) {
            (K::Slider(_, true), Act::IconSize(_) | Act::Mag(_) | Act::Glass(_)) => {}
            // (Off: what it looks like on. On: nothing to show without the pointer in the Dock.)
            (K::Switch(false, true), Act::MagOn) => {}
            (K::Pictures(kind, sel), Act::IconStyle(_)) => {
                let k = pic_at(&w.r, kind.labels().len(), x, self.s);
                let p = pic_rect(&w.r, k, self.s);
                if k == *sel || !wg::inside(&rf(p.left, p.top, p.right, p.bottom + PIC_LABEL * self.s), x, self.cy(y)) {
                    return None;
                }
            }
            _ => return None,
        }
        self.value_act(i, x)
    }

    /// The hovered option the desktop shows now (marked on its control); None = none.
    pub fn set_shown(&mut self, a: Option<Act>) {
        if a == self.shown {
            return;
        }
        for x in [self.shown, a].into_iter().flatten() {
            if let Some(r) = self.widgets.iter().find(|w| w.act.same(x)).map(|w| w.r) {
                self.invalidate_content(&inflate(&r, 14.0 * self.s, 8.0 * self.s));
            }
        }
        self.shown = a;
    }

    #[allow(clippy::too_many_arguments)]
    fn lay_hero(&mut self, g: &Gfx, left: f32, right: f32, y: f32, glyph: char, tint: catalog::tint::Rgb, title: &str, text: &str) -> f32 {
        // macOS 27: the pane's icon, name and description stand on the window itself (no card),
        // the name ≈ 1.5× the row text, the icon ≈ 2× a row's tile (General, measured).
        let s = self.s;
        let pad = 16.0 * s;
        let tile = 48.0 * s;
        let cx = (left + right) / 2.0;
        let t0 = y + 6.0 * s;
        self.tiles.push((rf((cx - tile / 2.0).round(), t0.round(), (cx + tile / 2.0).round(), (t0 + tile).round()), glyph, tint));
        let ty = t0 + tile + 10.0 * s;
        self.texts.push((rf(left + pad, ty, right - pad, ty + 27.0 * s), title.to_string(), Ts::HeroTitle));
        let mut bottom = ty + 29.0 * s;
        self.hero_title = Some(bottom);
        if !text.is_empty() {
            let avail = (right - left - 2.0 * pad - 80.0 * s).max(10.0);
            let lines = (g.measure(&self.f.fmt_hero_text, text) / avail).ceil().clamp(1.0, 4.0);
            let th = lines * 16.0 * s;
            self.texts.push((rf(left + pad + 40.0 * s, bottom, right - pad - 40.0 * s, bottom + th + 2.0 * s), text.to_string(), Ts::HeroText));
            bottom += th + 2.0 * s;
        }
        bottom + 20.0 * s
    }

    #[allow(clippy::too_many_arguments)]
    fn lay_group(&mut self, g: &Gfx, left: f32, right: f32, mut y: f32, title: Option<&str>, rows: Vec<Row>, foot: Option<&str>, q: &str) -> f32 {
        let s = self.s;
        if let Some(t) = title {
            y += HEAD_GAP * s;
            self.texts.push((rf(left + 2.0 * s, y, right, y + 18.0 * s), t.to_string(), Ts::Head));
            y += 24.0 * s;
        }
        let top = y;
        let n = rows.len();
        for (i, row) in rows.into_iter().enumerate() {
            let h = if matches!(row.ctl, Ctl::Pictures(..)) {
                PIC_ROW_H * s
            } else if row.note.is_empty() && !matches!(row.ctl, Ctl::Meter(_)) {
                if row.tile.is_some() {
                    ROW_TILE_H * s
                } else {
                    ROW_H * s
                }
            } else {
                ROW_NOTE_H * s
            };
            let rr_ = rf(left, y, right, y + h);
            if !q.is_empty() && model::matches(&row.haystack(), q) {
                self.marks.push(rr_);
            }
            let tx = self.lay_row(g, &row, rr_);
            y += h;
            if i + 1 < n {
                self.seps.push((tx, right - 12.0 * s, y - s.max(1.0) * 0.5));
            }
        }
        self.cards.push(rf(left, top, right, y));
        if let Some(f) = foot {
            let avail = (right - left - 8.0 * s).max(10.0);
            let lines = (g.measure(&self.f.fmt_note, f) / avail).ceil().clamp(1.0, 4.0);
            let fh = lines * 14.0 * s;
            self.texts.push((rf(left + 4.0 * s, y + 6.0 * s, right - 4.0 * s, y + 6.0 * s + fh + 2.0 * s), f.to_string(), Ts::Note));
            y += fh + 8.0 * s;
        }
        y + GROUP_GAP * s
    }

    /// One row inside `r`: returns where its text starts (the separator's left end).
    fn lay_row(&mut self, g: &Gfx, row: &Row, r: D2D_RECT_F) -> f32 {
        let s = self.s;
        let pad = 12.0 * s;
        let mut tx = r.left + pad;
        let cy = (r.top + r.bottom) / 2.0;
        if let Some((glyph, tint)) = row.tile {
            let d = 22.0 * s;
            self.tiles.push((rf(tx.round(), (cy - d / 2.0).round(), (tx + d).round(), (cy + d / 2.0).round()), glyph, tint));
            tx += d + 10.0 * s;
        } else if let Some(glyph) = row.glyph {
            let d = 22.0 * s;
            self.glyphs.push((rf(tx, cy - d / 2.0, tx + d, cy + d / 2.0), glyph, Gs::Row, 1.0));
            tx += d + 10.0 * s;
        }
        let cr = r.right - pad;
        // The control: its rect (right-aligned) and its widget.
        let ctl_h = 24.0 * s;
        let mut ctl_left = cr;
        let idx = self.widgets.len();
        match &row.ctl {
            Ctl::None => {}
            Ctl::Switch(on, en) => {
                let c = rf(cr - SWITCH_W * s, cy - SWITCH_H * s / 2.0, cr, cy + SWITCH_H * s / 2.0);
                self.widgets.push(Widget { r: c, k: K::Switch(*on, *en), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Seg(labels, sel, w) => {
                let c = rf(cr - w * s, cy - 11.0 * s, cr, cy + 11.0 * s);
                self.widgets.push(Widget { r: c, k: K::Seg(labels.clone(), *sel), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Slider(v, en, w, ends) => {
                let inset = if ends.is_some() { 22.0 * s } else { 0.0 };
                let c = rf(cr - w * s + inset, cy - 10.0 * s, cr - inset - 4.0 * s, cy + 10.0 * s);
                if let Some((a, b)) = ends {
                    self.glyphs.push((rf(cr - w * s, cy - 8.0 * s, cr - w * s + 16.0 * s, cy + 8.0 * s), *a, Gs::Dim, 0.8));
                    self.glyphs.push((rf(cr - 16.0 * s, cy - 8.0 * s, cr, cy + 8.0 * s), *b, Gs::Dim, 1.0));
                }
                self.widgets.push(Widget { r: c, k: K::Slider(*v, *en), act: row.act });
                ctl_left = cr - w * s;
            }
            Ctl::Popup(items, sel, en) => {
                let label = items.get(*sel).cloned().unwrap_or_default();
                let w = g.measure(&self.f.fmt, &label) + 34.0 * s;
                let c = rf(cr - w + 4.0 * s, cy - ctl_h / 2.0, cr + 4.0 * s, cy + ctl_h / 2.0);
                self.widgets.push(Widget { r: c, k: K::Popup(items.clone(), *sel, *en), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Value(v) | Ctl::Go(v) | Ctl::Link(v) => {
                let trail = match &row.ctl {
                    Ctl::Go(_) => Some('\u{E76C}'),
                    Ctl::Link(_) => Some('\u{E8A7}'),
                    _ => None,
                };
                let mut x = cr;
                if let Some(t) = trail {
                    let d = 12.0 * s;
                    self.glyphs.push((rf(x - d, cy - d / 2.0, x, cy + d / 2.0), t, Gs::Dim, 0.85));
                    x -= d + 6.0 * s;
                }
                if !v.is_empty() {
                    let max = ((r.right - r.left) * 0.55).max(60.0 * s);
                    let text = fit_text(g, &self.f.fmt, v, max);
                    let w = g.measure(&self.f.fmt, &text);
                    self.texts.push((rf(x - w - 1.0 * s, r.top, x + 1.0 * s, r.bottom), text, Ts::Value));
                    x -= w + 8.0 * s;
                }
                ctl_left = x;
                if row.whole() {
                    self.widgets.push(Widget { r, k: K::Whole, act: row.act });
                }
            }
            Ctl::Check(on) => {
                if *on {
                    let d = 14.0 * s;
                    self.glyphs.push((rf(cr - d, cy - d / 2.0, cr, cy + d / 2.0), '\u{E73E}', Gs::Accent, 1.0));
                }
                ctl_left = cr - 20.0 * s;
                self.widgets.push(Widget { r, k: K::Whole, act: row.act });
            }
            Ctl::Button(label, en) => {
                let w = g.measure(&self.f.fmt, label) + 26.0 * s;
                let c = rf(cr - w, cy - 12.0 * s, cr, cy + 12.0 * s);
                self.widgets.push(Widget { r: c, k: K::Push(label.clone(), *en, false), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Buttons(items) => {
                let gap = 8.0 * s;
                let ws: Vec<f32> = items.iter().map(|(l, ..)| g.measure(&self.f.fmt, l) + 26.0 * s).collect();
                let mut x = cr - ws.iter().sum::<f32>() - gap * (items.len().saturating_sub(1)) as f32;
                ctl_left = x;
                for ((label, en, prominent, act), w) in items.iter().zip(ws) {
                    self.widgets.push(Widget { r: rf(x, cy - 12.0 * s, x + w, cy + 12.0 * s), k: K::Push(label.clone(), *en, *prominent), act: *act });
                    x += w + gap;
                }
            }
            Ctl::Swatches(sel) => {
                let c = rf(cr - SWATCHES_W * s, cy - SWATCH_D / 2.0 * s, cr, cy + SWATCH_D / 2.0 * s);
                self.widgets.push(Widget { r: c, k: K::Swatches(*sel), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Pictures(kind, sel) => {
                let n = kind.labels().len() as f32;
                let w = (n * PIC_W + (n - 1.0) * PIC_GAP) * s;
                let top = cy - (PIC_H + PIC_LABEL) * s / 2.0;
                let c = rf(cr - w, top.round(), cr, (top + (PIC_H + PIC_LABEL) * s).round());
                self.widgets.push(Widget { r: c, k: K::Pictures(*kind, *sel), act: row.act });
                ctl_left = c.left;
            }
            Ctl::Meter(v) => {
                let w = 160.0 * s;
                self.meters.push((rf(cr - w, cy - 3.0 * s, cr, cy + 3.0 * s), *v));
                ctl_left = cr - w;
            }
            Ctl::Busy(t) => {
                let mut x = cr;
                if !t.is_empty() {
                    let w = g.measure(&self.f.fmt, t);
                    self.texts.push((rf(x - w, r.top, x + 1.0 * s, r.bottom), t.clone(), Ts::Value));
                    x -= w + 10.0 * s;
                }
                self.spinners.push((x - 8.0 * s, cy));
                ctl_left = x - 18.0 * s;
            }
            Ctl::Field(ph) => {
                let c = rf(cr - 240.0 * s, cy - 12.0 * s, cr, cy + 12.0 * s);
                self.widgets.push(Widget { r: c, k: K::Field(ph), act: row.act });
                ctl_left = c.left;
            }
        }
        if self.widgets.len() > idx && matches!(self.widgets[idx].k, K::Whole) {
            self.rows.push((idx, r));
        }
        self.wtitle.resize(self.widgets.len(), row.title.clone());
        // The padlock: a small lock in front of the control (macOS asks for an administrator).
        if row.lock && !matches!(row.ctl, Ctl::Busy(_) | Ctl::None) {
            let d = 12.0 * s;
            let x = ctl_left - 8.0 * s;
            self.glyphs.push((rf(x - d, cy - d / 2.0, x, cy + d / 2.0), '\u{E72E}', Gs::Dim, 1.0));
            ctl_left = x - d;
        }
        // Label (+ note), cut to the room left of the control.
        let lr = (ctl_left - 12.0 * s).max(tx + 20.0 * s);
        if !row.title.is_empty() {
            let title = fit_text(g, &self.f.fmt, &row.title, lr - tx);
            if matches!(row.ctl, Ctl::Pictures(..)) {
                // Picture rows: the label at the pictures' top (macOS), the note under it.
                let t0 = r.top + 12.0 * s;
                self.texts.push((rf(tx, t0, lr, t0 + 19.0 * s), title, Ts::Body));
                if !row.note.is_empty() {
                    let note = fit_text(g, &self.f.fmt_note, &row.note, lr - tx);
                    self.texts.push((rf(tx, t0 + 19.0 * s, lr, t0 + 36.0 * s), note, Ts::Note));
                }
            } else if row.note.is_empty() {
                self.texts.push((rf(tx, r.top, lr, r.bottom), title, Ts::Body));
            } else {
                self.texts.push((rf(tx, r.top + 7.0 * s, lr, r.top + 26.0 * s), title, Ts::Body));
                let note = fit_text(g, &self.f.fmt_note, &row.note, lr - tx);
                self.texts.push((rf(tx, r.top + 26.0 * s, lr, r.bottom - 4.0 * s), note, Ts::Note));
                if matches!(row.ctl, Ctl::Slider(..)) {
                    self.slider_notes.push((idx, self.texts.len() - 1));
                }
            }
        }
        tx
    }

    /// The Liquid Glass preview card, centred in its own card, and the Clear ↔ Tinted slider.
    fn lay_glass(&mut self, left: f32, right: f32, y: f32, tint: f32) -> f32 {
        let s = self.s;
        self.texts.push((rf(left + 2.0 * s, y, right, y + 18.0 * s), "Liquid Glass".into(), Ts::Head));
        let top = y + 24.0 * s;
        let cx = (left + right) / 2.0;
        let (cw, chh) = (GLASS_W * s, GLASS_H * s);
        let ct = top + 16.0 * s;
        let card = rf((cx - cw / 2.0).round(), ct.round(), (cx + cw / 2.0).round(), (ct + chh).round());
        self.widgets.push(Widget { r: card, k: K::Preview, act: Act::None });
        let sy = card.bottom + 24.0 * s;
        let inset = 30.0 * s;
        self.widgets.push(Widget { r: rf(card.left + inset, sy - 10.0 * s, card.right - inset, sy + 10.0 * s), k: K::Slider(tint, true), act: Act::Glass(0.0) });
        let note = rf(left + 14.0 * s, sy + 14.0 * s, right - 14.0 * s, sy + 30.0 * s);
        self.texts.push((note, "Clear to Tinted: tinted glass gives text more contrast".into(), Ts::Center));
        let bottom = sy + 38.0 * s;
        self.cards.push(rf(left, top, right, bottom));
        if model::matches("liquid glass clear tinted transparency", &self.search) {
            self.marks.push(rf(left, top, right, bottom));
        }
        bottom + GROUP_GAP * s
    }

    /// Game names as removable chips, wrapped, then an "Add Running App…" chip.
    fn lay_chips(&mut self, g: &Gfx, left: f32, right: f32, y: f32, games: &[String]) -> f32 {
        let s = self.s;
        self.texts.push((rf(left + 2.0 * s, y, right, y + 18.0 * s), "Games".into(), Ts::Head));
        let top = y + 24.0 * s;
        let pad = 12.0 * s;
        let mut x = left + pad;
        let mut yy = top + pad;
        let ch = 26.0 * s;
        let maxx = right - pad;
        let mut place = |w: f32| -> D2D_RECT_F {
            if x + w > maxx {
                x = left + pad;
                yy += ch + 8.0 * s;
            }
            let r = rf(x, yy, x + w, yy + ch);
            x += w + 8.0 * s;
            r
        };
        let mut out = Vec::new();
        for (i, name) in games.iter().enumerate() {
            let w = g.measure(&self.f.fmt_seg, name) + 40.0 * s;
            out.push(Widget { r: place(w.min(maxx - left - pad)), k: K::Chip(name.clone()), act: Act::RemoveGame(i) });
        }
        let label = "+ Add Running App…".to_string();
        let w = g.measure(&self.f.fmt_seg, &label) + 28.0 * s;
        out.push(Widget { r: place(w), k: K::Chip(label), act: Act::AddGame });
        self.widgets.extend(out);
        let bottom = yy + ch + pad;
        self.cards.push(rf(left, top, right, bottom));
        bottom + GROUP_GAP * s
    }

    /// Advance the switch springs (new switches start at rest). true = a knob still moves.
    fn step_fx(&mut self) -> bool {
        let dt = self.clock.dt();
        let curves = fx::Curves::now();
        let mut moving = false;
        let mut next = Vec::with_capacity(self.fx.len());
        for (i, w) in self.widgets.iter().enumerate() {
            let K::Switch(on, _) = w.k else { continue };
            let t = fx::Target { on: on as u8 as f32, press: (self.press == Some(i)) as u8 as f32, ..Default::default() };
            let mut f = self.fx.iter().find(|(a, _)| a.same(w.act)).map(|(_, f)| *f).unwrap_or_else(|| Fx::rest(&t));
            moving |= f.step(&t, &curves, dt);
            next.push((w.act, f));
        }
        self.fx = next;
        moving
    }

    /// Draw the window, or only `clip` (window pixels: what Windows asks to be painted; the
    /// rest of the surface still shows the same state).
    pub fn paint(&mut self, g: &Gfx, pal: &Palette, clip: Option<RECT>) {
        let all = rf(0.0, 0.0, self.w, self.h);
        let vis = match clip {
            Some(r) if r.left > 0 || r.top > 0 || (r.right as f32) < self.w || (r.bottom as f32) < self.h => rf(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32),
            _ => all,
        };
        let full = vis == all;
        // The switch springs move only in whole frames (their timer repaints everything).
        if full {
            if self.step_fx() {
                unsafe {
                    SetTimer(Some(self.hwnd), ANIM_TIMER, FRAME_MS, Some(anim_tick));
                }
            } else {
                self.clock.reset();
            }
        }
        let c = colors(pal);
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            if !full {
                rt.PushAxisAlignedClip(&vis, D2D1_ANTIALIAS_MODE_ALIASED);
            }
            // Clear keeps to the clip.
            rt.Clear(Some(&c.bg));
            if let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) {
                self.paint_content(g, &rt, &brush, pal, &c, &vis);
                if vis.top < (TOOLBAR_H + 2.0) * self.s {
                    self.paint_toolbar(&rt, &brush, pal, &c);
                }
                if vis.left < SIDE_W * self.s {
                    self.paint_sidebar(g, &rt, &brush, pal, &c);
                }
            }
            if !full {
                rt.PopAxisAlignedClip();
            }
            let _ = rt.EndDraw(None, None);
        }
    }

    unsafe fn text(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, t: &str, f: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        brush.SetColor(&c);
        rt.DrawText(&utf16(t), f, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }

    /// A rounded symbol tile: the colour with a soft top-to-bottom gradient, a white symbol.
    #[allow(clippy::too_many_arguments)]
    unsafe fn tile(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, glyph: char, tint: catalog::tint::Rgb, f: &IDWriteTextFormat, pal: &Palette) {
        let d = r.right - r.left;
        let rad = crate::ui::radii::icon(d).max(3.0);
        let (cr, cg, cb) = tint;
        let lift = |v: f32| (v + (1.0 - v) * 0.18).min(1.0);
        let stops = [(0.0, col(lift(cr), lift(cg), lift(cb), 1.0)), (1.0, col(cr * 0.92, cg * 0.92, cb * 0.92, 1.0))];
        let shape = rr(r.left, r.top, r.right, r.bottom, rad);
        match linear(rt, pt(r.left, r.top), pt(r.left, r.bottom), &stops) {
            Some(b) => rt.FillRoundedRectangle(&shape, &b),
            None => {
                brush.SetColor(&col(cr, cg, cb, 1.0));
                rt.FillRoundedRectangle(&shape, brush);
            }
        }
        if pal.dark && cr + cg + cb < 0.8 {
            brush.SetColor(&col(1.0, 1.0, 1.0, 0.14));
            rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
        }
        let _ = g;
        let mut buf = [0u16; 2];
        brush.SetColor(&col(1.0, 1.0, 1.0, 1.0));
        rt.DrawText(glyph.encode_utf16(&mut buf), f, r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    /// The pane; only what meets `vis` (window coordinates) is drawn.
    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_content(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, c: &Colors, vis: &D2D_RECT_F) {
        let s = self.s;
        let top = TOOLBAR_H * s;
        // `vis` in content coordinates.
        let v = rf(vis.left, vis.top + self.scroll, vis.right, vis.bottom + self.scroll);
        rt.PushAxisAlignedClip(&rf(SIDE_W * s, top, self.w, self.h), D2D1_ANTIALIAS_MODE_ALIASED);
        rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, -self.scroll));
        let rad = CARD_RADIUS * s;
        for r in &self.cards {
            brush.SetColor(&c.card);
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
            brush.SetColor(&c.card_edge);
            rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
        }
        // Search matches: a soft accent wash and ring (macOS highlights the found setting).
        for m in &self.marks {
            brush.SetColor(&with_a(pal.accent, 0.10));
            rt.FillRoundedRectangle(&rr(m.left + 1.0, m.top + 1.0, m.right - 1.0, m.bottom - 1.0, rad - 1.0), brush);
            brush.SetColor(&with_a(pal.accent, 0.55));
            rt.DrawRoundedRectangle(&rr(m.left + 1.5 * s, m.top + 1.5 * s, m.right - 1.5 * s, m.bottom - 1.5 * s, rad - 1.5 * s), brush, 1.5 * s, None);
        }
        // Whole-row controls: hovered or pressed.
        for (i, r) in &self.rows {
            let down = self.press == Some(*i);
            if self.hover == Some(*i) || down {
                brush.SetColor(&with_a(pal.text, if down { 0.08 } else { 0.04 }));
                rt.FillRoundedRectangle(&rr(r.left + 4.0 * s, r.top + 2.0 * s, r.right - 4.0 * s, r.bottom - 2.0 * s, 6.0 * s), brush);
            }
        }
        for (x0, x1, y) in &self.seps {
            brush.SetColor(&c.line);
            rt.FillRectangle(&rf(*x0, *y, *x1, *y + s.max(1.0) * 0.5_f32.max(1.0 / s)), brush);
        }
        for (r, glyph, tint) in self.tiles.iter().filter(|(r, ..)| meets(&inflate(r, 2.0 * s, 2.0 * s), &v)) {
            let f = if r.right - r.left > 40.0 * s { &self.f.icon_hero } else { &self.f.icon_small };
            self.tile(g, rt, brush, r, *glyph, *tint, f, pal);
        }
        for (r, glyph, st, a) in self.glyphs.iter().filter(|(r, ..)| meets(&inflate(r, 2.0 * s, 2.0 * s), &v)) {
            let colr = match st {
                Gs::Row => pal.text,
                Gs::Dim => pal.text3,
                Gs::Accent => pal.accent,
            };
            brush.SetColor(&with_a(colr, colr.a * a));
            let f = if r.bottom - r.top > 16.0 * s { &self.f.icon_row } else { &self.f.icon_small };
            let mut buf = [0u16; 2];
            rt.DrawText(glyph.encode_utf16(&mut buf), f, r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        for (r, t, st) in self.texts.iter().filter(|(r, ..)| meets(&inflate(r, 2.0 * s, 2.0 * s), &v)) {
            let (f, colr) = match st {
                Ts::Body => (&self.f.fmt, pal.text),
                Ts::Note => (&self.f.fmt_note, pal.text2),
                Ts::Head => (&self.f.fmt_head, pal.text),
                Ts::Value => (&self.f.fmt, pal.text2),
                Ts::HeroTitle => (&self.f.fmt_hero, pal.text),
                Ts::HeroText => (&self.f.fmt_hero_text, pal.text2),
                Ts::Center => (&self.f.fmt_center, pal.text2),
            };
            self.text(rt, brush, r, t, f, colr);
        }
        for (r, v) in &self.meters {
            let h = r.bottom - r.top;
            brush.SetColor(&c.control);
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
            let used = r.left + (r.right - r.left) * v.clamp(0.0, 1.0);
            brush.SetColor(&if *v > 0.9 { pal.red } else { pal.accent });
            rt.FillRoundedRectangle(&rr(r.left, r.top, used.max(r.left + h), r.bottom, h / 2.0), brush);
        }
        for (x, y) in &self.spinners {
            // A still spinner (nothing ticks while the window waits; the result repaints).
            crate::ui::widgets::spinner::draw(rt, brush, g, *x, *y, 8.0 * s, 0, pal, s);
        }
        // Shadows, knobs and the glass slider's end symbols reach past a control's rect.
        for (i, w) in self.widgets.iter().enumerate().filter(|(_, w)| meets(&inflate(&w.r, 32.0 * s, 24.0 * s), &v)) {
            self.paint_widget(g, rt, brush, pal, c, i, w);
        }
        if let Some(w) = self.focus.and_then(|i| self.widgets.get(i)) {
            let r = w.r;
            let h = r.bottom - r.top;
            let (r, rad) = match &w.k {
                K::Switch(..) => (r, wg::switch::radius(&r)),
                K::Chip(_) | K::Push(..) => (r, h / 2.0),
                K::Seg(..) => (r, segmented::inset_radius(&r)),
                K::Popup(..) => (r, h / 2.0),
                K::Field(_) => (r, 6.0 * s),
                K::Whole => (rf(r.left + 3.0 * s, r.top + 2.0 * s, r.right - 3.0 * s, r.bottom - 2.0 * s), 7.0 * s),
                K::Swatches(sel) => {
                    let c = swatch_rect(&r, *sel, s);
                    let gp = 2.5 * s;
                    (rf(c.left - gp, c.top - gp, c.right + gp, c.bottom + gp), (c.bottom - c.top) / 2.0 + gp)
                }
                K::Preview => (r, 14.0 * s),
                K::Widget(..) => (gallery::picture(&r, s), gallery::radius(s)),
                K::Minus => (r, h / 2.0),
                K::Pictures(_, sel) => {
                    let p = pic_rect(&r, *sel, s);
                    let gp = 3.5 * s;
                    (rf(p.left - gp, p.top - gp, p.right + gp, p.bottom + gp), 9.0 * s)
                }
                K::Slider(v, _) => {
                    let k = slider::inline_knob(&r, *v, s);
                    (k, (k.bottom - k.top) / 2.0)
                }
            };
            wg::focus_ring(rt, brush, &r, rad, pal, s);
        }
        rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        rt.PopAxisAlignedClip();
        if self.content_h > self.h + 0.5 {
            // Overlay scroll indicator (macOS style, thin).
            let track = self.h - top - 8.0 * s;
            let len = (track * (self.h - top) / (self.content_h - top)).max(30.0 * s);
            let pos = top + 4.0 * s + (track - len) * (self.scroll / (self.content_h - self.h));
            brush.SetColor(&with_a(pal.text, 0.22));
            rt.FillRoundedRectangle(&rr(self.w - 8.0 * s, pos, self.w - 4.0 * s, pos + len, 2.0 * s), brush);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_widget(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, c: &Colors, i: usize, w: &Widget) {
        let s = self.s;
        let r = w.r;
        let hot = self.hover == Some(i) || self.drag == Some(i);
        let down = self.press == Some(i);
        match &w.k {
            K::Switch(on, en) => {
                let f = self.fx.iter().find(|(a, _)| a.same(w.act)).map(|(_, f)| *f);
                let st = wg::switch::State { on: f.map(|f| f.on).unwrap_or(*on as u8 as f32), press: f.map(|f| f.press).unwrap_or(0.0), pending: false, enabled: *en };
                wg::switch::draw(rt, brush, &r, st, pal, s);
            }
            K::Seg(labels, sel) => {
                let label = |l: &str, lr: &D2D_RECT_F| {
                    brush.SetColor(&pal.text);
                    rt.DrawText(&utf16(l), &self.f.fmt_seg, lr, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                };
                segmented::draw_inset(rt, brush, &r, labels, *sel, (c.control, c.raised, c.line), &label, s);
            }
            K::Slider(v, en) => {
                slider::draw_inline(rt, brush, &r, *v, *en, c.control, pal, s);
                // The value the desktop shows while the pointer rests here: a small ring.
                if let Some(x) = self.shown.filter(|a| a.same(w.act)).and(self.mouse).map(|m| m.0.clamp(r.left, r.right)) {
                    let cy = (r.top + r.bottom) / 2.0;
                    brush.SetColor(&with_a(pal.accent, 0.9));
                    rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(x, cy), radiusX: 4.0 * s, radiusY: 4.0 * s }, brush, 1.5 * s, None);
                }
                if matches!(w.act, Act::Glass(_)) {
                    self.draw_glass_ends(g, rt, brush, &r, pal);
                }
            }
            K::Popup(items, sel, en) => {
                // macOS Tahoe pop-up: the value and ⌃⌄, a bezel only when hovered or pressed.
                // Tahoe: the bezel is a capsule (as every control's hover shape).
                if (hot || down) && *en {
                    brush.SetColor(&with_a(c.control, c.control.a * if down { 2.2 } else { 1.3 }));
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, (r.bottom - r.top) / 2.0), brush);
                }
                let label = items.get(*sel).cloned().unwrap_or_default();
                let fg = if *en { pal.text } else { pal.text3 };
                self.text(rt, brush, &rf(r.left + 11.0 * s, r.top, r.right - 18.0 * s, r.bottom), &label, &self.f.fmt, fg);
                let cx = r.right - 13.0 * s;
                let cy = (r.top + r.bottom) / 2.0;
                brush.SetColor(&if *en { pal.text2 } else { pal.text3 });
                let k = 2.6 * s;
                rt.DrawLine(pt(cx - k, cy - 2.0 * s), pt(cx, cy - 2.0 * s - k), brush, 1.3 * s, &g.round);
                rt.DrawLine(pt(cx, cy - 2.0 * s - k), pt(cx + k, cy - 2.0 * s), brush, 1.3 * s, &g.round);
                rt.DrawLine(pt(cx - k, cy + 2.0 * s), pt(cx, cy + 2.0 * s + k), brush, 1.3 * s, &g.round);
                rt.DrawLine(pt(cx, cy + 2.0 * s + k), pt(cx + k, cy + 2.0 * s), brush, 1.3 * s, &g.round);
            }
            K::Push(label, en, prominent) => {
                let fg = wg::button::draw_capsule(rt, brush, &r, *prominent && *en, *en, down, pal, s);
                if hot && *en && !*prominent {
                    brush.SetColor(&with_a(pal.text, 0.04));
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, (r.bottom - r.top) / 2.0), brush);
                }
                self.text(rt, brush, &r, label, &self.f.fmt_seg, if *en { fg } else { pal.text3 });
            }
            K::Swatches(sel) => {
                for (k, a) in Accent::SWATCHES.iter().enumerate() {
                    draw_swatch(rt, brush, &swatch_rect(&r, k, s), *a, k == *sel, pal, s);
                }
            }
            K::Preview => self.draw_card(g, rt, brush, r, pal),
            K::Widget(kind, size, on) => self.draw_widget(g, rt, brush, pal, &r, *kind, *size, *on, hot, down),
            K::Minus => self.draw_badge(rt, brush, pal, &r, false, hot, down, g),
            K::Pictures(kind, sel) => {
                for (k, label) in kind.labels().iter().enumerate() {
                    let p = pic_rect(&r, k, s);
                    pictures::draw(g, rt, brush, pal, *kind, k, &p, &self.f.icon_pic, s);
                    let rad = 7.0 * s;
                    if k == *sel {
                        // The selection ring in the accent colour, a little outside the picture.
                        let gp = 2.5 * s;
                        brush.SetColor(&pal.accent);
                        rt.DrawRoundedRectangle(&rr(p.left - gp, p.top - gp, p.right + gp, p.bottom + gp, rad + gp), brush, 2.5 * s, None);
                    } else if self.shown == Some(w.act.with_index(k as u8)) {
                        // The one the desktop shows while the pointer rests on it.
                        let gp = 2.5 * s;
                        brush.SetColor(&with_a(pal.accent, 0.45));
                        rt.DrawRoundedRectangle(&rr(p.left - gp, p.top - gp, p.right + gp, p.bottom + gp, rad + gp), brush, 1.5 * s, None);
                    } else {
                        brush.SetColor(&c.line);
                        rt.DrawRoundedRectangle(&rr(p.left + 0.5, p.top + 0.5, p.right - 0.5, p.bottom - 0.5, rad), brush, 1.0, None);
                    }
                    let lr = rf(p.left - 8.0 * s, p.bottom + 5.0 * s, p.right + 8.0 * s, p.bottom + PIC_LABEL * s);
                    // The selected one's name in bold (macOS 27 Appearance).
                    let (f, fg) = if k == *sel { (&self.f.fmt_center_sel, pal.text) } else { (&self.f.fmt_center, pal.text2) };
                    self.text(rt, brush, &lr, label, f, fg);
                }
            }
            K::Whole => {}
            K::Field(ph) => {
                brush.SetColor(&if pal.dark { col(0.0, 0.0, 0.0, 0.25) } else { col(1.0, 1.0, 1.0, 1.0) });
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 6.0 * s), brush);
                brush.SetColor(&if self.field_focus { with_a(pal.accent, 0.8) } else { c.line });
                let wdt = if self.field_focus { 2.0 * s } else { 1.0 };
                rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, 6.0 * s), brush, wdt, None);
                let tr = rf(r.left + 8.0 * s, r.top, r.right - 8.0 * s, r.bottom);
                // The Wi‑Fi password shows as dots; DNS servers as typed.
                let shown: String = if self.dns_for.is_some() { self.password.clone() } else { "•".repeat(self.password.chars().count()) };
                if self.password.is_empty() {
                    self.text(rt, brush, &tr, ph, &self.f.fmt, pal.text3);
                } else {
                    self.text(rt, brush, &tr, &shown, &self.f.fmt, pal.text);
                }
                if self.field_focus {
                    let tw = if self.password.is_empty() { 0.0 } else { g.measure(&self.f.fmt, &shown) };
                    brush.SetColor(&pal.accent);
                    let x = (tr.left + tw + 1.0 * s).min(tr.right);
                    rt.FillRectangle(&rf(x, r.top + 5.0 * s, x + 1.5 * s, r.bottom - 5.0 * s), brush);
                }
            }
            K::Chip(t) => {
                let h = r.bottom - r.top;
                let add = w.act == Act::AddGame;
                brush.SetColor(&if add { with_a(pal.accent, 0.18) } else if hot { with_a(c.control, c.control.a * 1.8) } else { c.control });
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, h / 2.0), brush);
                let tr = if add { r } else { rf(r.left, r.top, r.right - 16.0 * s, r.bottom) };
                self.text(rt, brush, &tr, t, &self.f.fmt_seg, if add { pal.accent } else { pal.text });
                if !add {
                    brush.SetColor(&if hot { pal.text } else { pal.text2 });
                    let (cx, cy, k) = (r.right - 13.0 * s, (r.top + r.bottom) / 2.0, 3.2 * s);
                    rt.DrawLine(pt(cx - k, cy - k), pt(cx + k, cy + k), brush, 1.3 * s, &g.round);
                    rt.DrawLine(pt(cx - k, cy + k), pt(cx + k, cy - k), brush, 1.3 * s, &g.round);
                }
            }
        }
    }

    unsafe fn paint_toolbar(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, c: &Colors) {
        let s = self.s;
        let x0 = (SIDE_W + 16.0) * s;
        // Back and forward (macOS 27: ‹ | › in one glass capsule with a hairline between the
        // halves), each dimmed with nowhere to go.
        let (back, fwd) = (self.back_rect(), self.fwd_rect());
        let h = back.bottom - back.top;
        let cap = rr(back.left, back.top, fwd.right, fwd.bottom, h / 2.0);
        if !pal.dark && !pal.hc {
            // A light glass capsule: a faint drop under it, a white face, a hairline.
            brush.SetColor(&col(0.0, 0.0, 0.0, 0.05));
            rt.FillRoundedRectangle(&rr(cap.rect.left, cap.rect.top + 1.0 * s, cap.rect.right, cap.rect.bottom + 1.0 * s, h / 2.0), brush);
            brush.SetColor(&col(1.0, 1.0, 1.0, 0.9));
        } else {
            brush.SetColor(&with_a(c.control, c.control.a * 0.9));
        }
        rt.FillRoundedRectangle(&cap, brush);
        brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.10) } else { col(0.0, 0.0, 0.0, 0.07) });
        rt.DrawRoundedRectangle(&rr(cap.rect.left + 0.5, cap.rect.top + 0.5, cap.rect.right - 0.5, cap.rect.bottom - 0.5, cap.radiusX - 0.5), brush, 1.0, None);
        brush.SetColor(&c.line);
        let mx = back.right.round();
        rt.FillRectangle(&rf(mx - 0.5 * s.max(1.0), back.top + h * 0.28, mx + 0.5 * s.max(1.0), back.bottom - h * 0.28), brush);
        let mut buf = [0u16; 2];
        for (r, can, hot, glyph) in [(back, self.can_back(), usize::MAX, '\u{E76B}'), (fwd, !self.forward.is_empty(), usize::MAX - 1, '\u{E76C}')] {
            if can && self.hover_side == Some(hot) {
                brush.SetColor(&c.control);
                let i = 2.0 * s;
                let (l, rr_) = if hot == usize::MAX { (r.left + i, r.right - 0.5 * i) } else { (r.left + 0.5 * i, r.right - i) };
                rt.FillRoundedRectangle(&rr(l, r.top + i, rr_, r.bottom - i, h / 2.0 - i), brush);
            }
            brush.SetColor(&if can { pal.text } else { pal.text3 });
            rt.DrawText(glyph.encode_utf16(&mut buf), &self.f.icon_nav, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        // A pane with a hero names itself there; its name comes up in the toolbar once the hero's
        // title has scrolled under it (macOS 27 General: no toolbar title above the hero).
        if self.hero_title.is_none_or(|b| self.scroll + TOOLBAR_H * s > b) {
            let tx = fwd.right + 14.0 * s;
            self.text(rt, brush, &rf(tx, back.top, self.w - 20.0 * s, back.bottom), self.pane.title(), &self.f.fmt_title, pal.text);
        }
        if self.scroll > 0.5 {
            brush.SetColor(&c.line);
            rt.FillRectangle(&rf(x0 - 16.0 * s, TOOLBAR_H * s - 1.0, self.w, TOOLBAR_H * s), brush);
        }
    }

    fn back_rect(&self) -> D2D_RECT_F {
        let s = self.s;
        let x0 = ((SIDE_W + 18.0) * s).round();
        let top = ((TOOLBAR_H - NAV_H) / 2.0 * s).round();
        rf(x0, top, x0 + (NAV_W * s).round(), top + (NAV_H * s).round())
    }

    fn fwd_rect(&self) -> D2D_RECT_F {
        let b = self.back_rect();
        rf(b.right, b.top, b.right + (b.right - b.left), b.bottom)
    }

    fn can_back(&self) -> bool {
        !self.history.is_empty() || self.pane.parent().is_some()
    }

    fn search_rect(&self) -> D2D_RECT_F {
        let s = self.s;
        rf(18.0 * s, 18.0 * s, (SIDE_W - 16.0) * s, 46.0 * s)
    }

    fn side_panel(&self) -> D2D_RECT_F {
        let s = self.s;
        rf(0.0, 0.0, SIDE_W * s, self.h)
    }

    unsafe fn paint_sidebar(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, c: &Colors) {
        let s = self.s;
        let p = self.side_panel();
        // macOS 27: the sidebar is part of the window, flush to its edges ("floating sidebars
        // are gone"), set off from the content by a hairline only.
        brush.SetColor(&c.side);
        rt.FillRectangle(&p, brush);
        brush.SetColor(&c.line);
        rt.FillRectangle(&rf(p.right - 1.0, p.top, p.right, p.bottom), brush);
        // Search field.
        let f = self.search_rect();
        let fh = f.bottom - f.top;
        brush.SetColor(&c.control);
        rt.FillRoundedRectangle(&rr(f.left, f.top, f.right, f.bottom, fh / 2.0), brush);
        if self.search_focus {
            brush.SetColor(&with_a(pal.accent, 0.8));
            rt.DrawRoundedRectangle(&rr(f.left, f.top, f.right, f.bottom, fh / 2.0), brush, 2.0 * s, None);
        }
        let mut buf = [0u16; 2];
        brush.SetColor(&pal.text2);
        let mg = rf(f.left + 6.0 * s, f.top, f.left + 24.0 * s, f.bottom);
        rt.DrawText('\u{E721}'.encode_utf16(&mut buf), &self.f.icon_small, &mg, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        let tr = rf(f.left + 28.0 * s, f.top, f.right - 24.0 * s, f.bottom);
        if self.search.is_empty() {
            self.text(rt, brush, &tr, "Search", &self.f.fmt, pal.text3);
        } else {
            let t = fit_text(g, &self.f.fmt, &self.search, tr.right - tr.left);
            self.text(rt, brush, &tr, &t, &self.f.fmt, pal.text);
            // Clear button (ⓧ).
            let cx = f.right - 13.0 * s;
            let cy = (f.top + f.bottom) / 2.0;
            brush.SetColor(&pal.text3);
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: 7.0 * s, radiusY: 7.0 * s }, brush);
            brush.SetColor(&c.side);
            let k = 2.6 * s;
            rt.DrawLine(pt(cx - k, cy - k), pt(cx + k, cy + k), brush, 1.4 * s, &g.round);
            rt.DrawLine(pt(cx - k, cy + k), pt(cx + k, cy - k), brush, 1.4 * s, &g.round);
        }
        if self.search_focus {
            let tw = if self.search.is_empty() { 0.0 } else { g.measure(&self.f.fmt, &self.search) };
            let x = (tr.left + tw + 1.0 * s).min(tr.right);
            brush.SetColor(&pal.accent);
            rt.FillRectangle(&rf(x, f.top + 6.0 * s, x + 1.5 * s, f.bottom - 6.0 * s), brush);
        }
        // The list (scrolls inside the panel, under the search field).
        rt.PushAxisAlignedClip(&rf(p.left, (SIDE_TOP - 4.0) * s, p.right, p.bottom - 4.0 * s), D2D1_ANTIALIAS_MODE_ALIASED);
        rt.SetTransform(&windows_numerics::Matrix3x2::translation(0.0, -self.side_scroll));
        let cur = self.pane.parent().unwrap_or(self.pane);
        for (k, (pane, r)) in self.side.iter().enumerate() {
            let sel = *pane == cur || (*pane == self.pane);
            if sel {
                brush.SetColor(&pal.accent);
                rt.FillRoundedRectangle(&rr(r.left, r.top + 1.0 * s, r.right, r.bottom - 1.0 * s, 8.0 * s), brush);
            } else if self.hover_side == Some(k) {
                brush.SetColor(&with_a(pal.text, 0.06));
                rt.FillRoundedRectangle(&rr(r.left, r.top + 1.0 * s, r.right, r.bottom - 1.0 * s, 8.0 * s), brush);
            }
            let cy = (r.top + r.bottom) / 2.0;
            let d = 20.0 * s;
            let t = rf((r.left + 6.0 * s).round(), (cy - d / 2.0).round(), (r.left + 6.0 * s + d).round(), (cy + d / 2.0).round());
            self.tile(g, rt, brush, &t, pane.glyph(), pane.tint(), &self.f.icon_tile, pal);
            let lr = rf(t.right + 9.0 * s, r.top, r.right - 6.0 * s, r.bottom);
            self.text(rt, brush, &lr, pane.title(), &self.f.fmt, if sel { pal.on_accent } else { pal.text });
        }
        if self.side.is_empty() && !self.search.trim().is_empty() {
            self.text(rt, brush, &rf(p.left, SIDE_TOP * s + 8.0 * s, p.right, SIDE_TOP * s + 30.0 * s), "No Results", &self.f.fmt_seg, pal.text3);
        }
        rt.SetTransform(&windows_numerics::Matrix3x2::identity());
        // Rows scrolled under the search field fade out instead of ending in a hard cut.
        if self.side_scroll > 0.5 {
            let top = (SIDE_TOP - 4.0) * s;
            let mut clear = c.side;
            clear.a = 0.0;
            if let Some(fade) = linear(rt, pt(0.0, top), pt(0.0, top + 14.0 * s), &[(0.0, c.side), (1.0, clear)]) {
                rt.FillRectangle(&rf(p.left, top, p.right, top + 14.0 * s), &fade);
            }
        }
        rt.PopAxisAlignedClip();
    }

    /// The Liquid Glass preview card: our picture with glass controls over it, composited with
    /// the real glass recipe at the current tint (`glasscard`), then the rims, glyphs and title.
    unsafe fn draw_card(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, pal: &Palette) {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        let s = self.s;
        let rad = 14.0 * s;
        if !pal.hc {
            glass_shadow(rt, brush, r, rad, if pal.dark { 0.45 } else { 0.16 }, 7.0 * s, 4.0 * s, 18.0 * s);
        }
        brush.SetColor(&if pal.hc { pal.opaque.unwrap_or(pal.glass) } else if pal.dark { col(0.20, 0.20, 0.21, 1.0) } else { col(1.0, 1.0, 1.0, 1.0) });
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.08) } else { col(0.0, 0.0, 0.0, 0.08) });
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
        let pad = (GLASS_PAD * s).round();
        let photo = rf(r.left + pad, r.top + pad, r.right - pad, (r.top + pad + PHOTO_H * s).round());
        let (pw, ph) = ((photo.right - photo.left) as usize, (photo.bottom - photo.top) as usize);
        if pw < 8 || ph < 8 {
            return;
        }
        // The picture is composed and made a bitmap only when what it shows changes (size,
        // theme, tint), not on every paint.
        let key = crate::ui::glasscard::key(pw, ph, s, pal.dark, rad - pad);
        let mut cache = self.card_bmp.borrow_mut();
        if cache.as_ref().is_none_or(|(k, _)| *k != key) {
            *cache = None;
            let px = crate::ui::glasscard::compose(pw, ph, s, pal.dark, rad - pad);
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
            if let Ok(bmp) = rt.CreateBitmap(D2D_SIZE_U { width: pw as u32, height: ph as u32 }, Some(px.as_ptr() as *const _), (pw * 4) as u32, &props) {
                *cache = Some((key, bmp));
            }
        }
        if let Some((_, bmp)) = cache.as_ref() {
            rt.DrawBitmap(bmp, Some(&photo), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        }
        drop(cache);
        let glyphs = ['\u{E72D}', '\u{E712}', '\u{E8C8}', '\u{E721}'];
        for (k, (b, brad)) in crate::ui::glasscard::buttons(pw as f32, s).iter().enumerate() {
            let b = rf(photo.left + b.left, photo.top + b.top, photo.left + b.right, photo.top + b.bottom);
            if pal.contour > 0.0 && !crate::ui::backdrop::shader_rim() {
                if let Some(c) = g.glass_ring(b, *brad, 0.75 * s, 0.0) {
                    brush.SetColor(&col(0.0, 0.0, 0.0, pal.contour * 0.6));
                    rt.FillGeometry(&c, brush, None);
                }
            }
            // (Liquid Glass's light is in the picture.)
            if crate::ui::backdrop::shader_rim() {
                side_line(g, rt, b, *brad, s, side_dark(if k == 3 { Glass::Regular } else { Glass::Clear }, pal.dark));
            } else {
                glass_rim(g, rt, b, *brad, s, pal.rim, pal.rim * pal.rim_fill);
            }
            brush.SetColor(&pal.text);
            let mut buf = [0u16; 2];
            let v = glyphs[k].encode_utf16(&mut buf);
            if k < 3 {
                rt.DrawText(v, &self.f.icon_small, &b, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            } else {
                let h = b.bottom - b.top;
                rt.DrawText(v, &self.f.icon_small, &rf(b.left + 4.0 * s, b.top, b.left + h, b.bottom), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                self.text(rt, brush, &rf(b.left + h, b.top, b.right - 6.0 * s, b.bottom), "Search", &self.f.fmt, pal.text2);
            }
        }
        let tx = photo.left + 4.0 * s;
        let ty = photo.bottom + 9.0 * s;
        self.text(rt, brush, &rf(tx, ty, photo.right, ty + 18.0 * s), "Evening Waves", &self.f.fmt_card_title, pal.text);
        self.text(rt, brush, &rf(tx, ty + 19.0 * s, photo.right, r.bottom - 4.0 * s), "Soft light on the water, drawn by Aroot.", &self.f.fmt_note, pal.text2);
    }

    /// The symbols at the glass slider's ends: clear glass (an outline) and tinted glass (filled).
    unsafe fn draw_glass_ends(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, pal: &Palette) {
        let s = self.s;
        let d = 15.0 * s;
        let cy = (r.top + r.bottom) / 2.0;
        let rad = 4.0 * s;
        let l = rf(r.left - 12.0 * s - d, cy - d / 2.0, r.left - 12.0 * s, cy + d / 2.0);
        let rt_ = rf(r.right + 12.0 * s, cy - d / 2.0, r.right + 12.0 * s + d, cy + d / 2.0);
        brush.SetColor(&pal.text2);
        let i = 0.75 * s;
        rt.DrawRoundedRectangle(&rr(l.left + i, l.top + i, l.right - i, l.bottom - i, rad), brush, 1.5 * s, None);
        rt.FillRoundedRectangle(&rr(rt_.left, rt_.top, rt_.right, rt_.bottom, rad), brush);
        brush.SetColor(&with_a(pal.text2, pal.text2.a * 0.6));
        rt.DrawLine(pt(l.left + 4.0 * s, l.bottom - 4.5 * s), pt(l.right - 4.5 * s, l.top + 4.0 * s), brush, 1.2 * s, &g.round);
    }

    /// Mouse wheel: the sidebar or the pane under the pointer scrolls.
    pub fn on_wheel(&mut self, delta: i16) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
            let _ = ScreenToClient(self.hwnd, &mut p);
        }
        let step = delta as f32 / 120.0 * 60.0 * self.s;
        let (cur, max) = if (p.x as f32) < SIDE_W * self.s { (&mut self.side_scroll, (self.side_h - self.h).max(0.0)) } else { (&mut self.scroll, (self.content_h - self.h).max(0.0)) };
        let n = (*cur - step).clamp(0.0, max);
        if (n - *cur).abs() > 0.1 {
            *cur = n;
            self.rehover();
            self.invalidate();
        }
    }

    /// Window y -> content y (below the toolbar the content is scrolled); -1 above it.
    fn cy(&self, y: f32) -> f32 {
        if y > TOOLBAR_H * self.s {
            y + self.scroll
        } else {
            -1.0
        }
    }

    #[cfg(aroot_dev)]
    /// Draw the pane into a PNG without showing the window.
    pub fn snapshot(&mut self, g: &Gfx, pal: &Palette, path: &std::path::Path) {
        self.paint(g, pal, None);
        if let Err(e) = self.surf.save_png(path) {
            crate::util::log(&format!("settings snapshot failed: {e}"));
        }
    }

    /// WM_PAINT: copy the rendered surface to the window.
    pub fn on_paint(&mut self, g: &Gfx, pal: &Palette) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            // Only what Windows asks for (a slider drag's row, the preview card): the rest of
            // the surface is current.
            self.paint(g, pal, Some(ps.rcPaint));
            self.surf.blit(hdc);
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if x < SIDE_W * self.s {
            return None;
        }
        let y = self.cy(y);
        // Controls first, then whole rows (a button inside a row wins).
        let inside = |w: &Widget, m: f32| x >= w.r.left - m && x <= w.r.right + m && y >= w.r.top - m && y <= w.r.bottom + m;
        // (The gallery's − lies over its preview.)
        self.widgets
            .iter()
            .position(|w| matches!(w.k, K::Minus) && inside(w, 2.0 * self.s))
            .or_else(|| self.widgets.iter().position(|w| !matches!(w.k, K::Preview | K::Whole) && inside(w, if matches!(w.k, K::Slider(..)) { 10.0 * self.s } else { 2.0 * self.s })))
            .or_else(|| self.widgets.iter().position(|w| matches!(w.k, K::Whole) && inside(w, 0.0)))
    }

    fn side_hit(&self, x: f32, y: f32) -> Option<usize> {
        let p = self.side_panel();
        if x < p.left || x > p.right || y < (SIDE_TOP - 4.0) * self.s || y > p.bottom {
            return None;
        }
        let y = y + self.side_scroll;
        self.side.iter().position(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y < r.bottom)
    }

    fn value_act(&self, i: usize, x: f32) -> Option<Act> {
        let w = self.widgets.get(i)?;
        Some(match &w.k {
            K::Slider(_, false) | K::Switch(_, false) | K::Push(_, false, _) | K::Popup(_, _, false) | K::Preview | K::Field(_) => return None,
            K::Swatches(_) => Act::Accent(swatch_at(&w.r, x, self.s) as u8),
            K::Pictures(kind, _) => w.act.with_index(pic_at(&w.r, kind.labels().len(), x, self.s) as u8),
            K::Slider(..) => w.act.with_value(slider::value_at(&w.r, 0.0, x)),
            K::Seg(labels, _) => w.act.with_index(segmented::segment_at(&w.r, labels.len(), x) as u8),
            _ => w.act,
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
        }
        self.invalidate();
        self.value_act(i, self.drag_x)
    }

    /// The slider being dragged, with its value.
    pub fn dragging_act(&self) -> Option<Act> {
        self.value_act(self.drag?, self.drag_x)
    }

    /// What widget `i` is: its action and its row's title.
    fn widget_id(&self, i: usize) -> Option<(Act, String)> {
        let w = self.widgets.get(i)?;
        Some((w.act, self.wtitle.get(i).cloned().unwrap_or_default()))
    }

    /// Forget the pressed control (and let go of our capture).
    fn end_press(&mut self) {
        self.press_id = None;
        if self.press.take().is_some() {
            unsafe {
                if GetCapture() == self.hwnd {
                    let _ = ReleaseCapture();
                }
            }
            self.invalidate();
        }
    }

    /// A chip's × (remove) area: the right end, where the glyph is drawn.
    fn on_close_mark(&self, i: usize, x: f32) -> bool {
        self.widgets.get(i).is_some_and(|w| matches!(w.act, Act::RemoveGame(_)) && x >= w.r.right - 26.0 * self.s)
    }

    /// The final value of a slider drag that a layout ended (applied and saved by the app).
    pub fn take_dropped(&mut self) -> Option<Act> {
        self.dropped.take()
    }

    /// WM_CAPTURECHANGED: another window took the mouse mid-drag. The drag ends where it was,
    /// saved like a release. A pressed control is let go without acting.
    pub fn capture_lost(&mut self) -> Outcome {
        if self.press.take().is_some() {
            self.invalidate();
        }
        match self.end_drag() {
            Some(a) => Outcome::Set(a, true),
            None => Outcome::None,
        }
    }

    /// WM_MOUSELEAVE: the pointer left the window, so nothing is hovered.
    pub fn mouse_left(&mut self) {
        self.tracking = false;
        self.mouse = None;
        self.quiet = None;
        if self.hover.take().is_some() | self.hover_side.take().is_some() {
            self.invalidate();
        }
    }

    /// Where a pop-up's menu opens: under the control, in screen coordinates.
    fn screen_below(&self, r: &D2D_RECT_F) -> POINT {
        let mut p = POINT { x: r.left as i32, y: (r.bottom - self.scroll) as i32 + 2 };
        unsafe {
            let _ = ClientToScreen(self.hwnd, &mut p);
        }
        p
    }

    /// A control was pressed (mouse up over it, or Space / Return): what it does.
    fn activate(&mut self, i: usize, x: f32) -> Outcome {
        let Some(w) = self.widgets.get(i).cloned() else { return Outcome::None };
        match (&w.k, w.act) {
            (K::Popup(items, sel, true), act) => Outcome::Popup { items: items.clone(), sel: *sel, at: self.screen_below(&w.r), act },
            (K::Field(_), _) => {
                self.field_focus = true;
                self.search_focus = false;
                self.invalidate();
                Outcome::None
            }
            // On the desktop in this size already: only its − does something.
            (_, Act::Go(p)) => self.open_pane(p, true),
            _ => match self.value_act(i, x) {
                Some(a) => Outcome::Set(a, true),
                None => Outcome::None,
            },
        }
    }

    /// Go to `p` and report the pane that was left.
    fn open_pane(&mut self, p: Pane, remember: bool) -> Outcome {
        match self.go(p, remember) {
            Some(old) => Outcome::Pane(old),
            None => Outcome::None,
        }
    }

    fn go_back(&mut self) -> Outcome {
        let target = step_from(self.pane, &mut self.history).or(self.pane.parent());
        let here = self.pane;
        match target {
            Some(p) => {
                let out = self.open_pane(p, false);
                if matches!(out, Outcome::Pane(_)) {
                    self.forward.push(here);
                }
                out
            }
            None => Outcome::None,
        }
    }

    fn go_forward(&mut self) -> Outcome {
        let Some(p) = step_from(self.pane, &mut self.forward) else { return Outcome::None };
        let here = self.pane;
        let out = self.open_pane(p, false);
        if matches!(out, Outcome::Pane(_)) {
            self.history.push(here);
        }
        out
    }

    pub fn on_mouse(&mut self, msg: u32, x: f32, y: f32) -> Outcome {
        match msg {
            WM_MOUSELEAVE => {
                self.mouse_left();
                Outcome::None
            }
            WM_MOUSEMOVE => {
                self.mouse = Some((x, y));
                if let Some(i) = self.drag {
                    // The button came up where we did not see it (Alt+Tab, capture lost).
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
                let hs = if wg::inside(&self.back_rect(), x, y) {
                    Some(usize::MAX)
                } else if wg::inside(&self.fwd_rect(), x, y) {
                    Some(usize::MAX - 1)
                } else {
                    self.side_hit(x, y)
                };
                if self.quiet.is_some_and(|q| !h.and_then(|i| self.widgets.get(i)).is_some_and(|w| w.act.same(q))) {
                    self.quiet = None;
                }
                if h != self.hover || hs != self.hover_side {
                    self.hover = h;
                    self.hover_side = hs;
                    self.invalidate();
                }
                Outcome::None
            }
            WM_LBUTTONDOWN => {
                // The focus ring shows only after keyboard use.
                self.focus = None;
                self.held = None;
                self.end_press();
                let was = (self.search_focus, self.field_focus);
                self.search_focus = false;
                self.field_focus = false;
                let f = self.search_rect();
                if wg::inside(&f, x, y) {
                    self.search_focus = true;
                    if !self.search.is_empty() && x >= f.right - 24.0 * self.s {
                        self.search.clear();
                        self.invalidate();
                        return Outcome::Relayout;
                    }
                    self.invalidate();
                    return Outcome::None;
                }
                if wg::inside(&self.back_rect(), x, y) {
                    self.invalidate();
                    return self.go_back();
                }
                if wg::inside(&self.fwd_rect(), x, y) {
                    self.invalidate();
                    return self.go_forward();
                }
                if let Some(k) = self.side_hit(x, y) {
                    let p = self.side[k].0;
                    self.invalidate();
                    return self.open_pane(p, true);
                }
                if let Some(i) = self.hit(x, y) {
                    self.quiet = self.widgets.get(i).map(|w| w.act);
                    if self.widgets.get(i).is_some_and(|w| matches!(w.k, K::Slider(_, true))) {
                        self.drag = Some(i);
                        self.drag_x = x;
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                        if let Some(a) = self.value_act(i, x) {
                            return Outcome::Set(a, false);
                        }
                    } else if self.widgets.get(i).is_some_and(|w| matches!(w.k, K::Field(_))) {
                        self.field_focus = true;
                    } else {
                        // Acts on release over the same control, like a button.
                        self.press = Some(i);
                        self.press_id = self.widget_id(i);
                        unsafe {
                            SetCapture(self.hwnd);
                        }
                    }
                }
                if was != (self.search_focus, self.field_focus) || self.press.is_some() {
                    self.invalidate();
                }
                Outcome::None
            }
            WM_LBUTTONUP => {
                if self.drag.is_some() {
                    self.drag_x = x;
                    return self.capture_lost();
                }
                let press = self.press;
                self.end_press();
                let Some(i) = press else { return Outcome::None };
                if self.hit(x, y) != Some(i) {
                    return Outcome::None;
                }
                if matches!(self.widgets[i].act, Act::RemoveGame(_)) && !self.on_close_mark(i, x) {
                    // A game chip's body selects it (Delete then removes it); only its × removes.
                    self.focus = Some(i);
                    self.invalidate();
                    return Outcome::None;
                }
                self.activate(i, x)
            }
            _ => Outcome::None,
        }
    }

    /// WM_CHAR: text for the search field or the password field.
    pub fn on_char(&mut self, ch: u16) -> Outcome {
        let Some(c) = char::from_u32(ch as u32) else { return Outcome::None };
        if c.is_control() {
            return Outcome::None;
        }
        if !self.field_focus && !self.search_focus {
            // Typing anywhere starts a search (the field takes the keyboard).
            if c == ' ' {
                return Outcome::None;
            }
            self.search_focus = true;
        }
        self.enter_text(&String::from(c))
    }

    /// Text typed or pasted into the field with the keyboard.
    fn enter_text(&mut self, text: &str) -> Outcome {
        if self.field_focus {
            add_text(&mut self.password, text, if self.dns_for.is_some() { Entry::Servers } else { Entry::Password });
            self.invalidate();
            return Outcome::None;
        }
        if !self.search_focus {
            return Outcome::None;
        }
        add_text(&mut self.search, text, Entry::Search);
        self.after_search()
    }

    /// The search changed: open the first pane it finds (the app lays out again).
    fn after_search(&mut self) -> Outcome {
        self.reveal_mark = true;
        self.invalidate();
        Outcome::Relayout
    }

    /// After a search relayout: if the open pane isn't among the results, open the first one.
    pub fn follow_search(&mut self) -> Option<Pane> {
        if self.search.trim().is_empty() || self.found.is_empty() || self.found.contains(&self.pane) {
            return None;
        }
        let p = self.found[0];
        self.go(p, false)
    }

    /// Ctrl+Tab / Ctrl+Shift+Tab and ↑ / ↓ (nothing focused) switch panes; Ctrl+F searches; Esc
    /// clears the search, closes the password field or the window; Ctrl+W closes. Tab /
    /// Shift+Tab move the focus ring; Space / Return press; ← / → step sliders and segments.
    pub fn on_key(&mut self, vk: u16, ctrl: bool, shift: bool, repeat: bool) -> Outcome {
        use windows::Win32::UI::Input::KeyboardAndMouse::*;
        let vk = VIRTUAL_KEY(vk);
        if ctrl && vk == VIRTUAL_KEY(b'W' as u16) {
            return Outcome::Close;
        }
        if ctrl && vk == VIRTUAL_KEY(b'F' as u16) {
            self.search_focus = true;
            self.field_focus = false;
            self.invalidate();
            return Outcome::None;
        }
        // (Not AltGr+V, which types a character on some keyboards.)
        if ctrl && vk == VIRTUAL_KEY(b'V' as u16) && unsafe { GetKeyState(VK_MENU.0 as i32) } >= 0 {
            // (The clipboard is read only for a field.)
            let into = !repeat && (self.field_focus || self.search_focus);
            return match into.then(|| clipboard_text(self.hwnd)).flatten() {
                Some(t) => self.enter_text(&t),
                None => Outcome::None,
            };
        }
        if self.field_focus {
            match vk {
                VK_TAB if !ctrl => {
                    self.held = None;
                    self.focus = self.widgets.iter().position(|w| matches!(w.k, K::Field(_)));
                    self.move_focus(shift);
                }
                VK_BACK => {
                    self.password.pop();
                    self.invalidate();
                }
                VK_RETURN => return Outcome::Set(if self.dns_for.is_some() { Act::DnsApply } else { Act::WifiPassword }, true),
                VK_ESCAPE => return Outcome::Set(if self.dns_for.is_some() { Act::DnsCancel } else { Act::WifiCancel }, true),
                _ => {}
            }
            return Outcome::None;
        }
        if self.search_focus {
            match vk {
                VK_BACK => {
                    if ctrl {
                        self.search.clear();
                    } else {
                        self.search.pop();
                    }
                    return self.after_search();
                }
                VK_ESCAPE => {
                    if self.search.is_empty() {
                        self.search_focus = false;
                        self.invalidate();
                        return Outcome::None;
                    }
                    self.search.clear();
                    return self.after_search();
                }
                VK_RETURN | VK_DOWN => {
                    self.search_focus = false;
                    self.invalidate();
                    return Outcome::None;
                }
                _ if !ctrl && vk != VK_TAB => return Outcome::None,
                _ => {}
            }
        }
        if vk == VK_ESCAPE {
            if !self.search.is_empty() {
                self.search.clear();
                return self.after_search();
            }
            return Outcome::Close;
        }
        let list: Vec<Pane> = self.side.iter().map(|(p, _)| *p).collect();
        let step_pane = |me: &mut Settings, d: i32| -> Outcome {
            if list.is_empty() {
                return Outcome::None;
            }
            let cur = me.pane.parent().unwrap_or(me.pane);
            let i = list.iter().position(|p| *p == cur).map(|i| i as i32).unwrap_or(-1);
            let n = list.len() as i32;
            let fin = me.end_drag();
            let out = me.open_pane(list[(i + d).rem_euclid(n) as usize], true);
            match (fin, &out) {
                // (The app looks after the change of pane; the layout for it takes the value along.)
                (Some(a), Outcome::Pane(_)) => {
                    me.dropped = Some(a);
                    out
                }
                (Some(a), _) => Outcome::Set(a, true),
                (None, _) => out,
            }
        };
        if ctrl && vk == VK_TAB {
            return step_pane(self, if shift { -1 } else { 1 });
        }
        if ctrl || self.drag.is_some() {
            return Outcome::None;
        }
        if vk == VK_TAB {
            self.held = None;
            self.move_focus(shift);
            return Outcome::None;
        }
        if self.focus.is_none() && (vk == VK_UP || vk == VK_DOWN) {
            return step_pane(self, if vk == VK_UP { -1 } else { 1 });
        }
        if vk == VK_BACK && self.focus.is_none() {
            return self.go_back();
        }
        if self.press.is_some() {
            return Outcome::None;
        }
        let Some(i) = self.focus else { return Outcome::None };
        let Some(w) = self.widgets.get(i).cloned() else { return Outcome::None };
        let r = w.r;
        let game = matches!(w.act, Act::RemoveGame(_));
        match (&w.k, vk) {
            (K::Switch(..) | K::Push(_, true, _) | K::Chip(_) | K::Whole | K::Popup(_, _, true) | K::Field(_) | K::Widget(..) | K::Minus, VK_SPACE | VK_RETURN) if !game => {
                // The toggle bit flips on every real press, not on auto-repeat.
                let t = unsafe { GetKeyState(vk.0 as i32) } & 1 != 0;
                if self.held == Some((vk.0, t)) {
                    return Outcome::None;
                }
                self.held = Some((vk.0, t));
                self.activate(i, r.left)
            }
            // One removal per press: holding the key must not empty the protected list.
            (K::Chip(_), VK_DELETE | VK_BACK) if game && repeat => Outcome::None,
            (K::Chip(_), VK_DELETE | VK_BACK) if game => {
                let last = !self.widgets.get(i + 1).is_some_and(|w| matches!(w.act, Act::RemoveGame(_)));
                if last && i > 0 && self.widgets.get(i - 1).is_some_and(|w| matches!(w.act, Act::RemoveGame(_))) {
                    self.focus = Some(i - 1);
                }
                // The chip after it takes its place, and the focus.
                self.focus_stays = true;
                match self.value_act(i, r.left) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            (K::Slider(v, true), VK_LEFT | VK_RIGHT) => {
                let k = key_steps(w.act);
                let Some(nv) = slider::stepped(*v, if vk == VK_LEFT { -k } else { k }) else { return Outcome::None };
                match self.value_act(i, slider::knob_x(&r, 0.0, nv)) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            (K::Swatches(sel), VK_LEFT | VK_RIGHT) => {
                let k = if vk == VK_LEFT { sel.checked_sub(1) } else { Some(sel + 1).filter(|k| *k < Accent::SWATCHES.len()) };
                let Some(k) = k else { return Outcome::None };
                let c = swatch_rect(&r, k, self.s);
                match self.value_act(i, (c.left + c.right) / 2.0) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            (K::Pictures(kind, sel), VK_LEFT | VK_RIGHT) => {
                let n = kind.labels().len();
                let k = if vk == VK_LEFT { sel.checked_sub(1) } else { Some(sel + 1).filter(|k| *k < n) };
                let Some(k) = k else { return Outcome::None };
                let p = pic_rect(&r, k, self.s);
                match self.value_act(i, (p.left + p.right) / 2.0) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            (K::Seg(labels, sel), VK_LEFT | VK_RIGHT) => {
                let n = labels.len();
                let Some(k) = segmented::step(*sel, n, if vk == VK_LEFT { -1 } else { 1 }) else { return Outcome::None };
                match self.value_act(i, segmented::segment_center(&r, n, k)) {
                    Some(a) => Outcome::Set(a, true),
                    None => Outcome::None,
                }
            }
            _ => Outcome::None,
        }
    }

    /// Tab / Shift+Tab: the next (previous) enabled control gets the focus ring, scrolled into view.
    fn move_focus(&mut self, back: bool) {
        let usable: Vec<usize> = (0..self.widgets.len()).filter(|&i| !matches!(self.widgets[i].k, K::Switch(_, false) | K::Slider(_, false) | K::Push(_, false, _) | K::Popup(_, _, false) | K::Preview)).collect();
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
        // A text field takes the typing at once.
        self.field_focus = matches!(self.widgets[i].k, K::Field(_));
        self.search_focus &= !self.field_focus;
        let s = self.s;
        let r = self.widgets[i].r;
        let (top, bottom) = (r.top - 10.0 * s, r.bottom + 10.0 * s);
        let max = (self.content_h - self.h).max(0.0);
        if top < self.scroll + TOOLBAR_H * s {
            self.scroll = (top - TOOLBAR_H * s).clamp(0.0, max);
        } else if bottom > self.scroll + self.h {
            self.scroll = (bottom - self.h).clamp(0.0, max);
        }
        self.invalidate();
    }

    /// Screen point under the "Add Running App…" chip (for its menu).
    pub fn add_chip_screen(&self) -> Option<POINT> {
        let w = self.widgets.iter().find(|w| w.act == Act::AddGame)?;
        Some(self.screen_below(&w.r))
    }

    pub fn close(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        // The preview card's picture and its blur (megabytes) go with the window.
        self.card_bmp.borrow_mut().take();
        crate::ui::glasscard::release();
    }
}

/// The last pane of `list` that is another one than `here` (a search may have come back to a pane
/// that is in it), taken off with what follows it.
fn step_from(here: Pane, list: &mut Vec<Pane>) -> Option<Pane> {
    while let Some(p) = list.pop() {
        if p != here {
            return Some(p);
        }
    }
    None
}

/// Keyboard steps one press of ← / → moves a slider: a setting with few values goes from one to
/// the next.
fn key_steps(a: Act) -> f32 {
    match a {
        Act::KeyDelay(_) => 1.0 / 3.0 / slider::STEP,
        _ => 1.0,
    }
}

/// What a text field takes.
#[derive(Clone, Copy, PartialEq)]
enum Entry {
    Search,
    Password,
    /// Addresses and separators only.
    Servers,
}

/// Add typed or pasted `text` to a field: only what it takes, up to its length.
fn add_text(to: &mut String, text: &str, e: Entry) {
    let max = match e {
        Entry::Search => 60,
        // (WPA2 also has a key form of 64 hex digits.)
        Entry::Password => 64,
        Entry::Servers => 200,
    };
    let room = max - to.chars().count().min(max);
    let ok = |c: &char| !c.is_control() && (e != Entry::Servers || c.is_ascii_hexdigit() || matches!(c, '.' | ':' | ',' | ' '));
    // (A pasted list of servers may have one on each line.)
    let sep = |c: char| if e == Entry::Servers && c.is_control() { ' ' } else { c };
    to.extend(text.chars().map(sep).filter(ok).take(room));
}

/// The text on the clipboard, for a paste into `owner`: at most what the longest field takes (and
/// some line ends around it).
fn clipboard_text(owner: HWND) -> Option<String> {
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;
    const MAX: usize = 512;
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let h = HGLOBAL(h.0);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return None;
            }
            // SAFETY: the block is locked and holds at least that many units.
            let w = std::slice::from_raw_parts(p, (GlobalSize(h) / 2).min(MAX));
            let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
            let t = String::from_utf16_lossy(&w[..end]);
            let _ = GlobalUnlock(h);
            Some(t)
        });
        let _ = CloseClipboard();
        text
    }
}

/// One accent swatch: the colour (Multicolour as a spectrum), a faint rim, and a white dot
/// when selected (macOS).
pub(crate) unsafe fn draw_swatch(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, c: &D2D_RECT_F, a: Accent, selected: bool, pal: &Palette, s: f32) {
    let rad = (c.right - c.left) / 2.0;
    let (cx, cy) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
    let shape = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad, radiusY: rad };
    match crate::ui::appearance::swatch(a, pal.dark) {
        Some((r, g, b)) => {
            brush.SetColor(&col(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0));
            rt.FillEllipse(&shape, brush);
        }
        None => {
            let stops = [
                (0.0, col(1.0, 0.23, 0.19, 1.0)),
                (0.2, col(1.0, 0.62, 0.04, 1.0)),
                (0.4, col(1.0, 0.84, 0.04, 1.0)),
                (0.6, col(0.2, 0.8, 0.35, 1.0)),
                (0.8, col(0.04, 0.52, 1.0, 1.0)),
                (1.0, col(0.69, 0.32, 0.87, 1.0)),
            ];
            match linear(rt, pt(c.left, c.top), pt(c.right, c.bottom), &stops) {
                Some(b) => rt.FillEllipse(&shape, &b),
                None => {
                    brush.SetColor(&pal.accent);
                    rt.FillEllipse(&shape, brush);
                }
            }
        }
    }
    brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.25 } else { 0.12 }));
    rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: rad - 0.5, radiusY: rad - 0.5 }, brush, 1.0, None);
    if selected {
        brush.SetColor(&col(1.0, 1.0, 1.0, 1.0));
        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: 3.4 * s, radiusY: 3.4 * s }, brush);
    }
}

/// `aroot --settings-render <pane-id|all> [--dark] [dir]`: a pane (or every pane) of System
/// Settings as PNGs at scale 2 with sample Windows values, light or dark. The window is made
/// with the default procedure (no app runs here) and painted, never shown. Pane ids are the
/// titles in lower case without spaces or symbols ("desktopdock", "wifi", "privacysecurity").
#[cfg(aroot_dev)]
pub fn render_png(which: &str, dark: bool, dir: &std::path::Path, search: Option<&str>) -> Vec<String> {
    unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    let _ = std::fs::create_dir_all(dir);
    let mut report = Vec::new();
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return vec![format!("Direct2D failed: {e}")],
    };
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(plain),
            hInstance: windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: crate::app::MAIN_CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
    }
    let s = 2.0;
    let mon = RECT { left: 0, top: 0, right: 3840, bottom: 2400 };
    let which = which.to_lowercase();
    let targets: Vec<Pane> = catalog::ALL.iter().copied().filter(|p| which == "all" || pane_id(*p) == which).collect();
    if targets.is_empty() {
        return vec![format!("no pane called {which}; ids: {}", catalog::ALL.iter().map(|p| pane_id(*p)).collect::<Vec<_>>().join(", "))];
    }
    let cfg = Config::default();
    let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
    for p in targets {
        let path = dir.join(format!("settings-{}-{}.png", pane_id(p), if dark { "dark" } else { "light" }));
        match Settings::open_on(&g, p, s, mon) {
            Ok(mut st) => {
                st.live = Live::sample();
                if let Some(q) = search {
                    st.search = q.to_string();
                    st.reveal_mark = true;
                }
                st.refresh(&g, &cfg, mon, true);
                if st.follow_search().is_some() {
                    st.reveal_mark = true;
                    st.refresh(&g, &cfg, mon, true);
                }
                st.snapshot(&g, &pal, &path);
                st.close();
                report.push(format!("wrote {}", path.display()));
            }
            Err(e) => report.push(format!("failed {}: {e}", path.display())),
        }
    }
    report
}

#[cfg(aroot_dev)]
/// A pane's id on the command line: its title in lower case, letters and digits only.
pub fn pane_id(p: Pane) -> String {
    p.title().chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_lowercase()
}
