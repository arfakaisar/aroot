//! Spotlight: aroot's own search window (menu bar magnifier, Help > Search…, a global hotkey,
//! default Ctrl+Space).
//!
//! macOS 27 "Search or Ask" layout, centred on the display in use (the Dock's while it visits
//! one): a dark capsule field (dark in light mode too) with its top at 30% of the screen
//! height, and 14 DIP below it a separate glass panel (follows the theme) whose height moves on
//! a spring:
//!  - Empty field: the panel lists the four categories with their shortcuts (Ctrl+1…4 =
//!    Applications / Files / Actions / Clipboard, a chip in the field); a click picks one.
//!  - Typing: only real matches, grouped under small headers, in the panel; no match = no
//!    panel (no "search the web" filler). The selected hit completes inline in the field
//!    (" — Title" in the secondary colour, its icon at the field's right end); Tab accepts it.
//!  - Applications (Ctrl+1): an icon grid, 7 per row, arrows move in 2D; the field moves up to
//!    24%. Category switches are instant (no glide, no fade).
//!  - Ctrl+K (or → at the end of the text, or a right-click) shows the selected result's
//!    actions with their shortcuts; the shortcuts also work straight from the results.
//!  - With an asker registered by an extension (`features::ext::Asker`), Return asks it when
//!    nothing matched or the text reads as a question (ends with "?", or starts with a question
//!    word); the inline hint then reads " — Ask <label>". Shift+Return always asks; Tab accepts
//!    the Ask hint. The field collapses into a compact status pill (spinner, status words that
//!    blur in, widening for longer text), which grows down into the answer card once there is an
//!    answer. Without an asker, Return with nothing to open shakes the field (no browser).
//!  - Long-running actions use the same pill: `status(text)` / `status_done()` (any thread);
//!    a file search that is still running shows a spinner at the field's right end.
//!  - The selection glides between rows; new rows fade in; nothing moves while idle.
//!
//! Windows, like the menus: two glass hosts (`GlassHost`, DWM blur: the field and the panel)
//! behind one per-pixel-alpha layered window that draws everything with software Direct2D.
//! The layered window is activatable; a native EDIT child (never drawn: children of an
//! `UpdateLayeredWindow` window aren't composed) holds the text, so caret keys, selection,
//! clipboard, undo and IME are the system's own. The field is drawn from the EDIT's text and
//! selection.
//!
//! Safety: no timers while closed (the caret blinks and frames run only while open/animating);
//! every query runs on the search worker (`system::search`), icons on the icon loader threads.
//! Closed at once in game mode; the hotkey is `RegisterHotKey`, unregistered with the others.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::features::ext::SpotlightAnswer;
use crate::system::search::{self, Act, Engine, Filter, Hit, Icon, Kind, Section, Sys, WinEntry};
use crate::system::shell;
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;
use crate::ui::icons;
use crate::ui::latest::{Arrival, Generation, Keyed, Waiting};
use crate::util::log;

mod actions; // a result's actions and running them
mod field; // the search field (hidden EDIT) and its keys
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--spotlight-render)
mod view; // the drawing
mod window; // windows, frames, open/close, results, icons, window procedure

use actions::*;
use field::*;
#[cfg(aroot_dev)]
pub use shots::render_png;
use window::*;

pub(crate) use view::{dark_glass, field_palette};
pub(crate) use window::set_click_through;

/// `RegisterHotKey` id (the window that registered it gets WM_HOTKEY; app.rs routes it here).
pub const HOTKEY_ID: i32 = 0xA203;

const CLASS: PCWSTR = w!("arootSpotlight");

// Geometry (DIP). macOS 27 measures the field at 521 x 86 pt; ours keeps its proportions at
// 0.92 (Windows displays show fewer points per screen), the rows and the grid scale with it.
const FIELD_W: f32 = 480.0;
const FIELD_H: f32 = 80.0;
/// Field to panel.
const GAP: f32 = 14.0;
const PANEL_R: f32 = crate::ui::radii::SPOTLIGHT_PANEL;
/// Result rows (62 pt at the reference field), the empty field's category rows, action rows.
const ROW_H: f32 = 56.0;
const CAT_H: f32 = 44.0;
const ACT_H: f32 = 36.0;
const HEADER_H: f32 = 28.0;
const PAD_T: f32 = 8.0;
const PAD_B: f32 = 8.0;
/// Row icons; the inline hit's icon at the field's right end.
const ICON: f32 = 36.0;
const HIT_ICON: f32 = 30.0;
/// Field text starts here (after the magnifier) and ends this far from the right edge (the
/// inline hit's icon sits there).
const TEXT_X: f32 = 58.0;
const TEXT_R: f32 = 62.0;
/// Applications grid: 7 per row (reference cells 115 x 103 pt, icons 60 pt).
const GRID_COLS: usize = 7;
const CELL_W: f32 = 107.0;
const CELL_H: f32 = 96.0;
const GRID_ICON: f32 = 56.0;
const GRID_PAD: f32 = 16.0;
/// Rows visible before the list scrolls.
const MAX_ROWS: f32 = 7.5;
/// Field top, as a share of the monitor height (the Applications grid sits higher).
const TOP_SHARE: f32 = 0.30;
const TOP_SHARE_GRID: f32 = 0.24;
const SHADOW: f32 = 32.0;
/// Status pill: share of the field's width (at least) and height (macOS 27: 0.27 x 0.66).
const PILL_W: f32 = 0.27;
const PILL_H: f32 = 0.66;
/// Answer card (macOS 27: a portrait card ≈0.72× the field's width, × at its top left, expand
/// at its top right, a scroll bar and a reply field at the bottom): share of the field width
/// (expanded: the whole width), height limits, the top bar, the buttons, the reply field.
const CARD_W: f32 = 0.72;
const CARD_MIN_H: f32 = 200.0;
const CARD_MAX_H: f32 = 520.0;
const CARD_PAD: f32 = 20.0;
const CARD_TOP: f32 = 46.0;
const CARD_BTN: f32 = 26.0;
const REPLY_H: f32 = 36.0;
const REPLY_PAD: f32 = 10.0;
/// The answer's lines fade in one after another once the card has its size (macOS 27: about a
/// line per frame at 30 fps, each sharp after ≈100 ms).
const LINE_STAGGER: f32 = 0.035;
const LINE_FADE: f32 = 0.12;

// Motion (s).
const FADE_IN: f32 = 0.09;
const FADE_OUT: f32 = 0.10;
/// Panel height: a critically damped spring (no bounce), settles in ~0.25 s.
const SPRING_W: f32 = 26.0;
/// Answer card: width at 95% after ~0.17 s, height after ~0.27 s (all in ~0.33 s, no overshoot).
const CARD_SPRING_W: f32 = 28.0;
const CARD_SPRING_H: f32 = 18.0;
/// Field -> pill collapse (and back): critically damped, settled in ~0.2 s.
const COLLAPSE_W: f32 = 28.0;
/// The pill widens for a longer status: ease-out.
const WIDEN: f32 = 0.17;
/// Collapse timeline: the field text blurs out, a dot, the spinner, then the status blurs in.
const PILL_TEXT_OUT: f32 = 0.067;
const PILL_SPIN_AT: f32 = 0.167;
const PILL_WORDS_AT: f32 = 0.20;
/// Spinner: 8 dots, one step per frame of this length (the only motion while a pill waits,
/// so the frame timer slows to it).
const SPIN_STEP_MS: u32 = 83;
/// A file search still running after this long shows the field spinner.
const SEARCH_SPIN_AFTER: f32 = 0.25;
/// Launch: the field and panel grow 3% while they fade (macOS: ~133 ms).
const LAUNCH_OUT: f32 = 0.133;
const LAUNCH_GROW: f32 = 0.03;
/// Status text swap: the old words blur out, the new ones blur in a little later.
const SWAP_OUT: f32 = 0.10;
const SWAP_IN: f32 = 0.20;
const SWAP_DELAY: f32 = 0.06;
/// Status words blur in one at a time (macOS 27: ≈130–170 ms apart), the whole line in at most
/// `WORDS_MAX` + `SWAP_IN`.
const WORD_STAGGER: f32 = 0.15;
const WORDS_MAX: f32 = 0.45;
/// The empty field's category plate comes late (macOS 27: nothing under the field for the
/// first ≈0.4–0.8 s), then fades in (≈67 ms).
const PLATE_DELAY_MS: u32 = 600;
const PLATE_FADE: f32 = 0.067;
const GLIDE: f32 = 0.11;
const ROW_FADE: f32 = 0.14;
const ROW_STAGGER: f32 = 0.012;
const SLIDE: f32 = 0.16;
/// The field's "nothing to do" shake (Return with no match and no asker), like a refused
/// password field: seconds, sideways amplitude (DIP), back-and-forth cycles, fading out.
const SHAKE: f32 = 0.36;
const SHAKE_DX: f32 = 9.0;
const SHAKE_CYCLES: f32 = 3.0;

const WM_SPOT_RESULTS: u32 = WM_APP + 60;
const WM_SPOT_ICONS: u32 = WM_APP + 61;
const WM_SPOT_LAUNCH: u32 = WM_APP + 62;
const WM_SPOT_HIDE: u32 = WM_APP + 64;
const WM_SPOT_SYNC: u32 = WM_APP + 65;
const WM_SPOT_ANSWER: u32 = WM_APP + 66;
const WM_SPOT_STATUS: u32 = WM_APP + 67;
/// Put `Spot::pending_edit` into the EDIT (outside the state borrow).
const WM_SPOT_EDIT: u32 = WM_APP + 68;
const TIMER_ANIM: usize = 1;
const TIMER_CARET: usize = 2;
const TIMER_PLATE: usize = 3;
/// The end of `Spot::hold`: the prompt was answered (WPARAM = which hold; 0 = any).
const WM_SPOT_HELD: u32 = WM_APP + 480;
/// To the app's control window: bring this window (LPARAM) to the front, the Dock's way.
pub const WM_APP_SPOT_PICK: u32 = WM_APP + 481;
const TIMER_HOLD: usize = 380;
/// An administrator prompt that takes longer keeps its place without us.
const HOLD_MAX_MS: u32 = 3000;

use crate::ui::widgets::text_field::{self as tf, EM_LIMITTEXT, EM_REPLACESEL, EM_SETSEL, EN_CHANGE};

fn spring(t: f32) -> f32 {
    spring_at(SPRING_W, t)
}

/// Critically damped spring progress (0..1) with angular frequency `w` after `t` seconds.
fn spring_at(w: f32, t: f32) -> f32 {
    let x = w * t.max(0.0);
    1.0 - (1.0 + x) * (-x).exp()
}

// ---------------------------------------------------------------- actions

/// What can be done with a result (the action list, and the shortcuts that run them directly).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Primary,
    Admin,
    Reveal,
    OpenWith,
    Properties,
    Terminal,
    CloseWindow,
    Vault,
    Copy,
}

/// What a key asks of the results (`Spot::key_act`): it waits for the ones of the text in the
/// field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    Do(Action),
    /// Show the action list.
    Actions,
    Tab,
}

struct ActRow {
    action: Action,
    label: String,
    hint: &'static str,
    glyph: char,
}

// ---------------------------------------------------------------- the drawing

// A header is rare and short-lived: boxing every hit would cost more than the padding.
#[allow(clippy::large_enum_variant)]
enum Line {
    Header(String),
    Hit(Hit),
    /// The empty field's category rows (a click or Return picks the filter).
    Category(Filter),
}

struct Row {
    line: Line,
    /// Pixels from the top of the list content.
    top: f32,
    bottom: f32,
    /// Pixels from the panel's left edge (grid cells; list rows span the panel).
    left: f32,
    right: f32,
    /// Name and subtitle fitted to the row (normal, selected width), UTF-16: made when the row
    /// is first drawn, so once per result set and scale instead of every frame.
    fit: [OnceCell<(Vec<u16>, Vec<u16>)>; 2],
    /// More than one action (the selected row shows the way to them).
    more: OnceCell<bool>,
}

/// The status pill and answer card (`features::ext::Asker`, or `status()`): status line, body,
/// and its size (springs, or an ease-out widen).
struct Card {
    id: u64,
    /// Since the field collapsed into it (the dot -> spinner -> words timeline).
    born: Instant,
    /// A follow-up asked from the reply field: it shrank from the card, not from the field
    /// (no field text to blur out).
    from_card: bool,
    /// The expand button: the field's whole width and the room down to the Dock.
    expanded: bool,
    /// When each line of the body started fading in (the lines come one after another).
    lines: RefCell<Vec<Instant>>,
    /// Shrinking back into the field (`status_done`): gone once it gets there.
    closing: bool,
    /// The running size change is a widen (ease-out over `WIDEN`), not the springs.
    widen: bool,
    query: String,
    status: String,
    /// The status it replaced, blurring out since then.
    swap: Option<(String, Instant)>,
    body: String,
    done: bool,
    /// Size in pixels: now, where the springs started, where they go, since when.
    w: f32,
    h: f32,
    from: (f32, f32),
    to: (f32, f32),
    t0: Option<Instant>,
    scroll: f32,
    /// The body laid out (text, width bits).
    lay: RefCell<Option<(String, u32, IDWriteTextLayout)>>,
}

/// A text fitted to a width (`View::fitted`): kept for the frames that draw it again.
struct Fit {
    text: String,
    wide: Vec<u16>,
    /// Its words with their widths (the status line blurs in word by word).
    words: OnceCell<Vec<(Vec<u16>, f32)>>,
}

/// A `View::fits` entry: (which, source, width bits, fitted).
type FitEntry = (u8, String, u32, Rc<Fit>);

/// Everything that draws (no windows: `render_png` uses it on its own).
struct View {
    gfx: Gfx,
    pal: Palette,
    /// The field's palette: dark in both appearances (the contrast theme keeps its own).
    fpal: Palette,
    s: f32,
    surf: Surface,
    f_field: IDWriteTextFormat,
    f_name: IDWriteTextFormat,
    f_sub: IDWriteTextFormat,
    f_header: IDWriteTextFormat,
    f_hint: IDWriteTextFormat,
    f_chip: IDWriteTextFormat,
    f_glyph: IDWriteTextFormat,
    f_tile: IDWriteTextFormat,
    f_small_glyph: IDWriteTextFormat,
    f_cell: IDWriteTextFormat,
    f_body: IDWriteTextFormat,
    f_status: IDWriteTextFormat,
    /// The answer card's reply field (one line).
    f_reply: IDWriteTextFormat,
    /// Field text and selection (UTF-16 indices; `caret` is the moving end).
    text: String,
    sel: (u32, u32),
    caret: u32,
    caret_on: bool,
    focused: bool,
    /// The field text laid out, with the text and field height it was made for (a frame,
    /// the caret blink and `fit_scroll` share it instead of laying it out again).
    field_lay: std::cell::RefCell<Option<(String, u32, IDWriteTextLayout)>>,
    scroll_x: f32,
    filter: Filter,
    /// The rows are laid out as the Applications grid.
    grid: bool,
    /// The asker's label (read when Spotlight opens): the "Ask …" row and the placeholder.
    ask_label: Option<String>,
    /// The field's sideways offset while it shakes (Return with nothing to open or ask).
    shake_dx: f32,
    /// The answer card's reply field holds the EDIT (Some = its text): typing goes there and
    /// Return asks it as a new question.
    reply: Option<String>,
    /// The card button under the pointer (1 = close, 2 = expand, 3 = send).
    card_hot: u8,
    /// The empty field's category plate fading in since then (it comes late after opening).
    plate_t0: Option<Instant>,
    /// The plate is waiting for `TIMER_PLATE` (nothing under the field yet).
    plate_wait: bool,
    rows: Vec<Row>,
    content_h: f32,
    scroll: f32,
    selected: Option<usize>,
    /// The action list (the result it belongs to, its rows, the selected one).
    acts: Option<(Hit, Vec<ActRow>, usize)>,
    /// Sliding between the results and the action list: (start, towards the actions).
    slide: Option<(Instant, bool)>,
    /// The highlight glides from this content x, y (results or actions) since this moment.
    glide: Option<(Instant, f32, f32)>,
    /// Rows that just arrived fade in: row index -> stagger order; since `fresh_t0`.
    fresh: HashMap<usize, usize>,
    fresh_t0: Option<Instant>,
    /// Icons by `icon_key` (source and pixel size: rows and grid cells differ).
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    /// The tile look the bitmaps were baked for (`View::tiles_key`).
    tiles: (u64, bool),
    /// The brush every frame draws with (made once: the render target stays).
    brush: Option<ID2D1SolidColorBrush>,
    /// Texts fitted once and drawn on many frames (the slide, the caret blink, the spinning
    /// pill).
    fits: RefCell<Vec<FitEntry>>,
    /// The answer body's line metrics (one buffer for every frame).
    line_buf: RefCell<Vec<DWRITE_LINE_METRICS>>,
    card: Option<Card>,
    /// Results arrived without the file index part yet, since then (the field spinner).
    searching: Option<Instant>,
    /// Content width in pixels (the wider of field and panel); panel height (animates; 0 =
    /// no panel).
    w: f32,
    h: f32,
    margin: f32,
}

// ---------------------------------------------------------------- the window

#[derive(Clone, Copy, PartialEq)]
enum Fade {
    None,
    In(Instant),
    Out(Instant),
    /// Out after a launch: grows a little instead of shrinking.
    Launch(Instant),
}

struct Spot {
    view: View,
    /// Glass behind the field and behind the panel.
    host: GlassHost,
    host2: GlassHost,
    bg: HWND,
    bg2: HWND,
    /// The panel's glass window is shown.
    panel_on: bool,
    fg: HWND,
    edit: HWND,
    font: HFONT,
    font_s: f32,
    engine: Engine,
    /// Made on the first icon request after opening, dropped on hide (its threads exit).
    icons: Option<icons::IconLoader>,
    pending_icons: HashSet<String>,
    /// TIMER_ANIM is running (re-arming it would push its first tick back: with a steady
    /// stream of wheel events the glide would never get a frame).
    anim_timer: bool,
    /// Content top-left on screen (before the open/close scale): the field's top.
    gx: i32,
    gy: i32,
    /// The display Spotlight opened on (the grid moves the field up on it).
    mon: RECT,
    max_list: f32,
    fade: Fade,
    open: bool,
    shown: bool,
    h_from: f32,
    h_to: f32,
    h_t0: Option<Instant>,
    /// The searches asked for, and the one the rows on screen answer (a fuller answer to it keeps
    /// the selection).
    gen: Generation,
    /// A key pressed before the results for the text in the field were in.
    want: Waiting<Want>,
    last_mouse: (i32, i32),
    /// The row under a pressed button, and where it was pressed.
    pressed: Option<(Keyed<String>, (i32, i32))>,
    drag_anchor: Option<u32>,
    launch: Option<(Hit, Action)>,
    sync_queued: bool,
    /// The query generation started by a category switch: its answer replaces the rows at
    /// once (no fade, no spring).
    snap_gen: u64,
    /// Last ask request id.
    ask_seq: u64,
    /// The field shakes since then (Return found nothing to open and no asker).
    shake: Option<Instant>,
    /// TIMER_ANIM's interval (ms): fast while things move, slow while only a spinner turns.
    anim_ms: u32,
    /// Text for the EDIT, set by `WM_SPOT_EDIT` outside the state borrow (entering or leaving
    /// the reply field); syncs wait until it is in.
    pending_edit: Option<String>,
    /// "Run as Administrator": the window stays in front, unseen, until Windows' prompt is
    /// answered. A prompt asked for by a program in the background only blinks in the taskbar,
    /// which Aroot hides. The number tells an old prompt's end from this one's.
    hold: Option<usize>,
    holds: usize,
}

thread_local! {
    static ST: RefCell<Option<Spot>> = const { RefCell::new(None) };
    /// (window the hotkey is registered on, last log line)
    static HK: RefCell<(Option<HWND>, String)> = const { RefCell::new((None, String::new())) };
    /// The app's control window (Empty Trash tells it when the bin changed).
    static CTRL: Cell<isize> = const { Cell::new(0) };
}

/// The content window (answers from other threads are posted to it) and the answer waiting
/// for the UI thread.
static FG: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ANSWER: std::sync::Mutex<Option<SpotlightAnswer>> = std::sync::Mutex::new(None);
/// The latest `status()` / `status_done()` call waiting for the UI thread (None inside = done).
static STATUS: std::sync::Mutex<Option<Option<String>>> = std::sync::Mutex::new(None);
/// The card id of a `status()` pill (asker requests count up from 1).
const STATUS_ID: u64 = u64::MAX;

/// Quitting (`ui::release`): everything Spotlight keeps ready goes; its search thread ends
/// with the engine.
pub fn release() {
    drop(ST.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())));
}

pub fn is_open() -> bool {
    with(|sp| sp.open).unwrap_or(false)
}

/// One of Spotlight's windows (so the app treats it as its own, not as a foreground app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|sp| h == sp.fg || h == sp.bg || h == sp.bg2 || h == sp.edit).unwrap_or(false)
}

/// An answer for the card (`features::ext::answer`; any thread). Kept until the UI thread
/// takes it; a newer one for the same request replaces it (an empty status keeps the last).
pub fn post_answer(a: SpotlightAnswer) {
    if let Ok(mut g) = ANSWER.lock() {
        let mut a = a;
        if let Some(old) = g.take() {
            if old.id == a.id && a.status.is_empty() {
                a.status = old.status;
            }
        }
        *g = Some(a);
    }
    let fg = FG.load(std::sync::atomic::Ordering::Relaxed);
    if fg != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(fg as *mut _)), WM_SPOT_ANSWER, WPARAM(0), LPARAM(0));
        }
    }
}

/// A long-running action's status (any thread; ignored while Spotlight is closed): the field
/// collapses into a compact pill with a spinner and `text`; a newer text blurs in and the pill
/// widens. Used by the local extension's assistant hook and anything else that keeps Spotlight
/// waiting.
#[allow(dead_code)] // driven by machine-local extensions (`features::ext`)
pub fn status(text: &str) {
    post_status(Some(text.to_string()));
}

/// The action behind `status()` finished: the pill grows back into the field.
#[allow(dead_code)] // driven by machine-local extensions (`features::ext`)
pub fn status_done() {
    post_status(None);
}

#[allow(dead_code)]
fn post_status(v: Option<String>) {
    if let Ok(mut g) = STATUS.lock() {
        *g = Some(v);
    }
    let fg = FG.load(std::sync::atomic::Ordering::Relaxed);
    if fg != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(fg as *mut _)), WM_SPOT_STATUS, WPARAM(0), LPARAM(0));
        }
    }
}

enum FrameEnd {
    More,
    Done,
    Hide,
    /// Faded out, but kept in front (`Spot::hold`).
    Hold,
}

// ---------------------------------------------------------------- public entry points

/// Open Spotlight on the display in use (`mon`, scale `s`) with the open `windows` (from the
/// dock). `gentle`: a game is in front, so only the plain request for the foreground is made (no
/// injected input, no shared input state). Must run on the UI thread.
pub fn open(pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, windows: Vec<WinEntry>, gentle: bool) {
    // Windows' text size: Spotlight grows as a whole, as far as the display has room.
    let s = s * crate::ui::textsize::zoom(s, crate::ui::textsize::size(&mon), (821.0, 560.0));
    let exists = ST.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true));
    if !exists {
        match unsafe { create(pal, bd, s) } {
            Ok(sp) => ST.with(|c| *c.borrow_mut() = Some(sp)),
            Err(e) => {
                log(&format!("spotlight: cannot create the window: {e}"));
                return;
            }
        }
    }
    if with(|sp| sp.prepare_open(pal, mon, s, windows)) != Some(true) {
        return;
    }
    let Some((bg, fg, edit)) = wins() else { return };
    // Outside the borrow: these send WM_ACTIVATE / WM_SETFOCUS back to us.
    unsafe {
        let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(fg, SW_SHOW);
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) && !gentle {
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(edit));
        // Closed with an answer up: the field gets its text back from the reply now, not after
        // the selection below.
        if let Some(t) = with(|sp| sp.pending_edit.take()).flatten() {
            let _ = SetWindowTextW(edit, &HSTRING::from(t));
        }
        // A remembered query is selected, so typing replaces it (macOS).
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    sync_from_edit();
}

/// Put `text` in the open field, caret at its end (shell mode: Win+R opens it in `>` mode).
pub fn set_query(text: &str) {
    let Some((_, _, edit)) = wins() else { return };
    unsafe {
        let _ = SetWindowTextW(edit, &HSTRING::from(text));
        let n = text.encode_utf16().count();
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(n)), Some(LPARAM(n as isize)));
    }
    sync_from_edit();
}

/// Fade out (Esc, a click elsewhere, the toggle).
pub fn close() {
    if with(|sp| sp.begin_close()).is_none() {
        if let Some(fg) = ST.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.fg))) {
            unsafe {
                let _ = PostMessageW(Some(fg), WM_SPOT_HIDE, WPARAM(1), LPARAM(0));
            }
        }
    }
}

/// Hide at once (game mode, display change).
pub fn hide_now() {
    let Some((bg, bg2, fg)) = with(|sp| {
        let was = sp.shown;
        sp.hidden();
        was.then_some((sp.bg, sp.bg2, sp.fg))
    })
    .flatten() else {
        return;
    };
    unsafe {
        let _ = ShowWindow(fg, SW_HIDE);
        let _ = ShowWindow(bg, SW_HIDE);
        let _ = ShowWindow(bg2, SW_HIDE);
    }
}

/// Theme / accent / transparency changed.
pub fn set_palette(pal: &Palette) {
    with(|sp| {
        if sp.view.set_palette(*pal) && sp.open {
            // The rows on screen get their icons in the new look.
            sp.request_icons();
        }
        sp.set_hosts_dark();
        if sp.shown {
            sp.draw();
        }
    });
}

/// DWM restart / display change: rebuild the blur (and close, the geometry is stale).
pub fn recover(bd: Option<&Backdrop>) {
    hide_now();
    with(|sp| {
        sp.host.recover(bd);
        sp.host2.recover(bd);
    });
}

/// (Un)register the global shortcut on `hwnd` (the app's control window). `spec` like
/// "ctrl+space"; "" / "off" = none. Logs once when the shortcut is taken by another app.
pub fn register_hotkey(hwnd: HWND, on: bool, spec: &str) {
    CTRL.with(|c| c.set(hwnd.0 as isize));
    HK.with(|hk| {
        let mut hk = hk.borrow_mut();
        if let Some(h) = hk.0.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(h), HOTKEY_ID);
            }
        }
        let spec = spec.trim().to_lowercase();
        if !on || hwnd.is_invalid() || spec.is_empty() || matches!(spec.as_str(), "off" | "none" | "false" | "0") {
            return;
        }
        let status = match crate::features::capture::parse_hotkey(&spec) {
            None => format!("spotlight: spotlight_hotkey '{spec}' is not a shortcut (e.g. ctrl+space)"),
            Some((mods, vk)) => unsafe {
                if RegisterHotKey(Some(hwnd), HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                    hk.0 = Some(hwnd);
                    format!("spotlight: {spec} opens Spotlight")
                } else {
                    format!("spotlight: {spec} is taken by another app; change spotlight_hotkey in config.ini")
                }
            },
        };
        if status != hk.1 {
            log(&status);
            hk.1 = status;
        }
    });
}
