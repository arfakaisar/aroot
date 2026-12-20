//! macOS-style bottom dock (Liquid Glass).
//!
//! Two windows: `bg` (Composition blur, clipped by an antialiased rounded rect) and `fg`
//! (layered, per-pixel alpha, holding the glass + icons). Icons are "baked" once into
//! bitmaps (icon + shadow), so each animation frame only copies bitmaps. The shell icons
//! themselves are loaded on background threads (`icons::IconLoader`); until they arrive a
//! neutral glass tile with the app's initial stands in, then the icon fades in.

use std::collections::HashMap;
use std::time::Instant;

use windows::core::Interface;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::sysinfo;
use crate::ui::apptile;
use crate::ui::backdrop::GlassHost;
use crate::ui::gfx::*;
use crate::ui::dockmark;
use crate::ui::icons::{self, IconLoader, Pixels};
use crate::ui::lens::{self, Lens};
use crate::ui::motion::{ease_in_out, ease_out, smoothstep};

/// Posted to the dock window when background icon loads finished (call `collect_icons`).
pub const WM_APP_ICONS: u32 = WM_APP + 30;

/// Empty space on each side of an icon (fraction of the slot size), like the macOS icon grid.
const ICON_INSET: f32 = 0.075;

// The plate around the icons, as shares of the icon slot (`base`). Measured on macOS 27
// (First Look 0:07.8, face-on): the plate is ≈ 1.55× the visible tile tall, the tile sits
// ≈ 0.28–0.30 of its side from the plate's edges and ≈ 0.25 from its neighbour, the gap
// around the separator is ≈ 2.7 ordinary gaps. (A tile is 0.85 of the slot: `ICON_INSET`.)
/// Room above the slot (the tile's own inset comes on top).
const PAD_TOP: f32 = 0.155;
/// Room below the slot; the running dot sits in it.
const PAD_BOTTOM: f32 = 0.165;
/// Room left of the first and right of the last slot.
const PAD_X: f32 = 0.155;
/// Space between two slots.
const SPACING: f32 = 0.06;
/// Extra space for the separator before the Trash.
const SEP: f32 = 0.36;

/// One bounce hop (s); bounces always end after whole hops (back on the ground).
const BOUNCE_PERIOD: f32 = 0.62;
/// Attention request (a flashing window): this many hops, then it stays still (macOS).
const ATTENTION_HOPS: f32 = 3.0;
/// Launch feedback: hop until a window appears, at most this many hops.
const LAUNCH_HOPS: f32 = 16.0;
/// Icon fade-in once its image arrives from the loader (s).
const ICON_FADE: f32 = 0.18;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Pinned,
    Running,
    Trash,
}

#[derive(Clone, Debug)]
pub enum Launch {
    Path(String),
    Aumid(String),
    None,
}

/// Shadow margin around a baked tile (fraction of the tile size).
const TILE_MARGIN: f32 = apptile::MARGIN;

/// One icon size the loader delivered (None: the app has no icon at that size).
type SizedPixels = (i32, Option<Pixels>);

pub struct Item {
    pub kind: Kind,
    pub key: String,
    pub alt: String,
    pub name: String,
    pub launch: Launch,
    pub icon_src: String,
    pub windows: Vec<HWND>,
    tile_small: Option<ID2D1Bitmap>,
    tile_big: Option<ID2D1Bitmap>,
    /// What the current tiles were baked from/for ("src|base|big|dark|squircle").
    tile_sig: String,
    /// The `tile_sig` the last render wanted (current sizes, palette and shape).
    want_sig: String,
    /// Pixels delivered by the loader, waiting to be baked: (load signature, [(size, pixels)]).
    px: Option<(String, Vec<SizedPixels>)>,
    /// Load signature requested from the loader and not answered yet.
    icon_pending: Option<String>,
    /// Load signature that produced no icon at all (don't ask again).
    icon_failed: Option<String>,
    /// The first real icon arrived at this moment (fade-in).
    icon_fade: Option<Instant>,
    pub scale: f32,
    appear: f32,
    pub leaving: bool,
    /// (start, duration, ends when a window appears)
    bounce: Option<(Instant, f32, bool)>,
    /// The app asked for attention (flashing window) and hasn't been activated since.
    attention: bool,
    /// An attention request came in during another bounce: its hops start when that one ends.
    attention_queued: bool,
    /// Badge and progress bar (`dock_badges`).
    pub mark: dockmark::Mark,
    /// Visual offset (px) that eases back to 0: neighbours sliding after a reorder, a drop.
    xoff: f32,
    yoff: f32,
    /// Spring velocities of scale, appear, xoff, yoff (they keep their speed when retargeted).
    vel: [f32; 4],
}

impl Item {
    pub fn new(kind: Kind, key: String, name: String, launch: Launch, icon_src: String) -> Item {
        Item {
            kind,
            alt: name.to_lowercase(),
            key,
            name,
            launch,
            icon_src,
            windows: Vec::new(),
            tile_small: None,
            tile_big: None,
            tile_sig: String::new(),
            want_sig: String::new(),
            px: None,
            icon_pending: None,
            icon_failed: None,
            icon_fade: None,
            scale: 1.0,
            appear: 1.0,
            leaving: false,
            bounce: None,
            attention: false,
            attention_queued: false,
            mark: dockmark::Mark::default(),
            xoff: 0.0,
            yoff: 0.0,
            vel: [0.0; 4],
        }
    }

    pub fn pin_spec(&self) -> Option<String> {
        match &self.launch {
            Launch::Path(p) => Some(p.clone()),
            Launch::Aumid(a) => Some(format!("aumid:{a}")),
            Launch::None => None,
        }
    }

    /// Source handed to the icon loader (the Trash asks for its current full/empty state).
    fn request_src(&self) -> &str {
        if self.kind == Kind::Trash {
            icons::TRASH_QUERY
        } else {
            &self.icon_src
        }
    }
}

pub fn make_pin(spec: &str) -> Item {
    if let Some(a) = spec.strip_prefix("aumid:") {
        let src = format!("shell:AppsFolder\\{a}");
        let name = sysinfo::shell_display_name(&src).unwrap_or_else(|| a.to_string());
        return Item::new(Kind::Pinned, a.to_lowercase(), name, Launch::Aumid(a.to_string()), src);
    }
    if spec.to_lowercase().ends_with(".lnk") {
        let target = sysinfo::resolve_lnk(spec);
        let key = target.as_deref().unwrap_or(spec).to_lowercase();
        let name = sysinfo::file_stem(spec);
        return Item::new(Kind::Pinned, key, name, Launch::Path(spec.to_string()), spec.to_string());
    }
    let name = sysinfo::exe_display_name(spec);
    Item::new(Kind::Pinned, spec.to_lowercase(), name, Launch::Path(spec.to_string()), spec.to_string())
}

pub fn make_trash() -> Item {
    Item::new(Kind::Trash, "::trash".into(), "Trash".into(), Launch::Path("shell:RecycleBinFolder".into()), icons::TRASH_EMPTY.into())
}

/// `wins` ordered by the live z-order: the most recently used window first.
pub fn z_sorted(wins: &[HWND]) -> Vec<HWND> {
    if wins.len() < 2 {
        return wins.to_vec();
    }
    let mut out = Vec::with_capacity(wins.len());
    unsafe {
        let mut h = GetTopWindow(None).unwrap_or_default();
        let mut guard = 0;
        while !h.is_invalid() && out.len() < wins.len() && guard < 50_000 {
            if wins.contains(&h) && !out.contains(&h) {
                out.push(h);
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
            guard += 1;
        }
    }
    for &w in wins {
        if !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

/// May window commands (minimize, zoom, close, ...) be sent to `h`? Never to the desktop or
/// taskbar (WM_CLOSE to Progman opens the Shut Down dialog).
pub fn is_command_target(h: HWND) -> bool {
    // Never a running game's window (no keys, menus or close sent to it: ADR-026).
    !h.is_invalid() && unsafe { IsWindow(Some(h)).as_bool() } && !sysinfo::is_shell_window(h) && !sysinfo::is_game_window(h)
}

pub struct RunWin {
    pub hwnd: HWND,
    pub key: String,
    pub launch: Launch,
    pub icon_src: String,
    pub name: String,
}

#[derive(Clone, Copy, Default)]
pub struct Geo {
    pub s: f32,
    pub base: f32,
    pub mag: f32,
    pub spacing: f32,
    pub padx: f32,
    pub pad_top: f32,
    pub pad_bottom: f32,
    pub sep_w: f32,
    pub bg_h: f32,
    pub margin: f32,
    pub radius: f32,
    /// Name label: capsule height (0.40 × the resting icon), its tail (0.07 × the magnified
    /// icon) and the room from the tail's tip to the icon (0.19 × the resting icon), macOS 27.
    pub label_h: f32,
    pub label_tail: f32,
    pub label_gap: f32,
    pub ov_x: i32,
    pub ov_y: i32,
    pub ov_w: i32,
    pub ov_h: i32,
    /// Width of the monitor the dock is on.
    pub mon_w: f32,
}

impl Geo {
    pub fn reserve(&self) -> i32 {
        (self.margin + self.bg_h).ceil() as i32 + 2
    }
}

/// Left button held on an icon: a click, or (after moving a few pixels) a drag.
struct Press {
    key: String,
    x0: f32,
    y0: f32,
    /// Pointer x minus the icon's left edge at the press.
    grab: f32,
    x: f32,
    y: f32,
    dragging: bool,
    /// The order changed during this drag.
    moved: bool,
}

/// What a left-button release on the dock means.
pub enum DockUp {
    None,
    Click(usize),
    /// A drag ended: the order (and maybe the pinned set) changed -> persist `pin_specs()`.
    Reordered,
    /// A pinned icon was dragged off the dock: unpin it.
    Remove(usize),
}

pub struct Dock {
    pub bg: HWND,
    pub fg: HWND,
    pub host: GlassHost,
    surf: Surface,
    pub items: Vec<Item>,
    pub geo: Geo,
    mouse: Option<(f32, f32)>,
    pub tracking: bool,
    press: Option<Press>,
    /// A drag changed the order and it hasn't been saved yet (see `take_order_dirty`).
    order_dirty: bool,
    /// The dragged icon moved since the last frame (one redraw per frame, not per event).
    drag_moved: bool,
    last_tick: Instant,
    intro: Option<Instant>,
    /// Baked dock background glass: (bitmap, shadow padding, cap width, key).
    bg_cache: Option<(ID2D1Bitmap, f32, f32, (u64, u32))>,
    /// Baked capsule label: (name, palette key, bitmap, width, height).
    /// Baked hover labels, most recent first (a sweep across the dock re-shows the same few;
    /// each bake pays the shadow and rim).
    label_cache: Vec<(String, u64, ID2D1Bitmap, f32, f32)>,
    label_fmt: IDWriteTextFormat,
    letter_fmt: IDWriteTextFormat,
    pub squircle: bool,
    /// Slide-away state: value goes 0 (shown) .. 1 (hidden), tweened from `hide_from` to `hide_to`.
    hide_from: f32,
    hide_to: f32,
    hide_start: Option<Instant>,
    /// Pointer is resting on the bottom-edge trigger while the dock is hidden.
    pub hot: bool,
    /// An app is fullscreen on this monitor: hidden, the dock shows no pill (it would sit on
    /// the video); only the bottom-edge strip calls it, as on macOS.
    pub no_pill: bool,
    /// Keyboard focus (Ctrl+Alt+F3): the item with the focus ring. An index for the app, but it
    /// follows its item (by key) when the list changes (`keep_kbd`): an app quitting never
    /// moves it onto another app.
    pub kbd: Option<usize>,
    /// Files are dragged over this item and it would take them (drawn darkened, like macOS).
    pub drop_hl: Option<usize>,
    /// Apps or folders dragged onto the dock would be pinned in front of this item (a marker
    /// shows the slot, macOS "drag into the Dock to add").
    pub drop_gap: Option<usize>,
    /// A window-preview card is open above the dock (suppresses the name label).
    pub preview_open: bool,
    loader: IconLoader,
    /// First-seen order of every window (stable order for click-to-cycle).
    seen: HashMap<isize, u64>,
    seen_next: u64,
    /// Last Recycle Bin state query (rate limit).
    trash_checked: Option<Instant>,
    /// `tiles_key` after the last full `ensure_tiles` pass.
    tiles_done: Option<u64>,
    /// The blur window is faded out because the glass is entirely below the screen edge.
    bg_clipped: bool,
    /// The liquid edge's clip (the glass outline) and the rect it was made for.
    lens_clip: Option<([u32; 5], ID2D1Geometry)>,
    /// Liquid edge: refraction band baked from the wallpaper, under the glass.
    pub lens: Lens,
    /// Off-screen renders only (`--dock-render`): the flat colour painted under the dock.
    pub shot_bg: Option<D2D1_COLOR_F>,
    /// The last frame sent to the window, element by element (see `Pass`), with a key of its
    /// size, place and look; None = the next frame is drawn and sent whole.
    shown: Option<(u64, Vec<Mark>)>,
    shown_at: Option<Instant>,
    /// `--dock-bench`: frames, pixels sent, whole frames.
    #[cfg(aroot_dev)]
    sent: (u64, u64, u64),
}

/// Showing: a cubic ease-out with no overshoot, as measured on macOS 27 (≈170–200 ms, three
/// even steps and a hard stop). Hiding keeps its gentler ease-in-out.
const SHOW_SECS: f32 = 0.20;
const HIDE_SECS: f32 = 0.24;

/// Everything in the palette that changes how a baked label looks.
fn pal_key(pal: &Palette) -> u64 {
    pal.look_key()
}

impl Dock {
    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> windows::core::Result<Dock> {
        Ok(Dock {
            bg: host.hwnd,
            fg,
            host,
            surf: Surface::new(g, 1, 1)?,
            items: Vec::new(),
            geo: Geo::default(),
            mouse: None,
            tracking: false,
            press: None,
            order_dirty: false,
            drag_moved: false,
            last_tick: Instant::now(),
            intro: None,
            bg_cache: None,
            label_cache: Vec::new(),
            label_fmt: g.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            letter_fmt: g.text_format(20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            squircle: true,
            shot_bg: None,
            hide_from: 0.0,
            hide_to: 0.0,
            hide_start: None,
            hot: false,
            no_pill: false,
            kbd: None,
            drop_hl: None,
            drop_gap: None,
            preview_open: false,
            loader: IconLoader::new(fg, WM_APP_ICONS),
            seen: HashMap::new(),
            seen_next: 0,
            trash_checked: None,
            tiles_done: None,
            bg_clipped: false,
            lens_clip: None,
            lens: Lens::new(fg),
            shown: None,
            shown_at: None,
            #[cfg(aroot_dev)]
            sent: (0, 0, 0),
        })
    }

    /// Item under the pointer (none while pressed or hidden).
    pub fn hovered(&self) -> Option<usize> {
        if self.press.is_some() {
            return None;
        }
        self.mouse.and_then(|(x, y)| self.hit(x, y))
    }

    fn index_of(&self, key: &str) -> Option<usize> {
        self.items.iter().position(|it| it.key == key)
    }

    /// The key of the item with the keyboard focus (taken before the list changes).
    fn kbd_key(&self) -> Option<String> {
        self.kbd.and_then(|i| self.items.get(i)).map(|it| it.key.clone())
    }

    /// After the list changed: the keyboard focus stays on its item (by key); if the item is
    /// gone, on the slot it had.
    fn keep_kbd(&mut self, key: Option<String>) {
        let (Some(i), Some(k)) = (self.kbd, key) else { return };
        self.kbd = Some(self.index_of(&k).unwrap_or(i.min(self.items.len().saturating_sub(1))));
    }

    // ------------------------------------------------------------ slide away (smart hide)

    /// Current slide value: 0 = fully shown, 1 = fully hidden.
    pub fn hide_value(&self) -> f32 {
        let Some(t0) = self.hide_start else { return self.hide_to };
        let showing = self.hide_to < self.hide_from;
        let dur = if showing { SHOW_SECS } else { HIDE_SECS };
        let t = t0.elapsed().as_secs_f32() / dur;
        // Reduce Motion: the plain symmetric ease both ways (no fast start).
        let e = if showing && !crate::ui::appearance::reduce_motion() { ease_out(t) } else { ease_in_out(t) };
        self.hide_from + (self.hide_to - self.hide_from) * e
    }

    /// Ask the dock to slide away (true) or come back (false). Returns true when it changes.
    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        let to = if hidden { 1.0 } else { 0.0 };
        if to == self.hide_to {
            return false;
        }
        self.hide_from = self.hide_value().clamp(0.0, 1.0);
        self.hide_to = to;
        self.hide_start = Some(Instant::now());
        if hidden {
            self.mouse = None;
            self.cancel_drag();
            self.press = None;
            // No bouncing behind the screen edge (the pill shows the attention request).
            for it in &mut self.items {
                it.bounce = None;
                it.attention_queued = false;
            }
        }
        self.hot = false;
        true
    }

    /// Hidden at once, without the slide (the Dock moves to another monitor).
    pub fn hide_now(&mut self) {
        self.set_hidden(true);
        self.hide_from = 1.0;
        self.hide_start = None;
    }

    pub fn wants_hidden(&self) -> bool {
        self.hide_to > 0.5
    }

    /// Hidden and at rest: the blur window can be switched off entirely.
    pub fn fully_hidden(&self) -> bool {
        self.wants_hidden() && self.hide_start.is_none()
    }

    fn hide_offset(&self) -> f32 {
        self.hide_value() * (self.geo.bg_h + self.geo.margin + 20.0 * self.geo.s)
    }

    /// Bottom-edge trigger strip (overlay coordinates) while hidden: generous (at least a
    /// quarter of the monitor, centered on the dock) so the pointer finds it easily.
    fn hot_zone(&self) -> D2D_RECT_F {
        let (bg_left, total) = self.rest_span();
        let s = self.geo.s;
        let ov_w = self.geo.ov_w as f32;
        let w = (self.geo.mon_w * 0.25).max(total + 40.0 * s).min(ov_w);
        let l = clampf(bg_left + total / 2.0 - w / 2.0, 0.0, ov_w - w);
        let h = (3.0 * s).max(2.0).round();
        rf(l, self.geo.ov_h as f32 - h, l + w, self.geo.ov_h as f32)
    }

    fn pill_rect(&self) -> D2D_RECT_F {
        let s = self.geo.s;
        let (bg_left, total) = self.rest_span();
        let w = (total * 0.30).clamp(90.0 * s, 220.0 * s) * if self.hot { 1.18 } else { 1.0 };
        let h = 5.0 * s;
        let cx = bg_left + total / 2.0;
        let b = self.geo.ov_h as f32 - 3.0 * s;
        rf(cx - w / 2.0, b - h, cx + w / 2.0, b)
    }

    /// The pill plus a small margin (clickable: it is painted with alpha 1/255).
    fn pill_hit_rect(&self) -> D2D_RECT_F {
        let p = self.pill_rect();
        let pad = 5.0 * self.geo.s;
        // Full (widened) pill size, so the area doesn't shrink while the pointer is on it.
        let cx = (p.left + p.right) / 2.0;
        let w = (p.right - p.left) * if self.hot { 1.0 } else { 1.18 };
        rf(cx - w / 2.0 - pad, p.top - pad, cx + w / 2.0 + pad, self.geo.ov_h as f32)
    }

    /// Is the overlay point on the hidden-dock trigger (strip or pill)?
    pub fn in_hot_zone(&self, x: f32, y: f32) -> bool {
        let inside = |r: D2D_RECT_F| x >= r.left && x <= r.right && y >= r.top - 1.0 && y <= r.bottom + 1.0;
        inside(self.hot_zone()) || (!self.no_pill && inside(self.pill_hit_rect()))
    }

    /// Screen rect of the dock at rest (unmagnified, fully shown).
    pub fn rest_bounds(&self) -> RECT {
        let (bg_left, total) = self.rest_span();
        let g = &self.geo;
        let bottom = g.ov_y + g.ov_h - g.margin as i32;
        RECT {
            left: g.ov_x + bg_left as i32,
            top: bottom - g.bg_h as i32,
            right: g.ov_x + (bg_left + total) as i32,
            bottom,
        }
    }

    /// Screen rect of an icon at rest (where a genie animation lands).
    pub fn item_rest_rect(&self, i: usize) -> RECT {
        let n = self.items.len();
        let (lefts, _, _, _) = self.layout(&vec![1.0; n]);
        let g = &self.geo;
        let size = if i < n { self.width_of(i, 1.0).max(g.base * 0.5) } else { g.base };
        let inset = size * ICON_INSET;
        let bottom = g.ov_h as f32 - g.margin - g.pad_bottom;
        let l = g.ov_x as f32 + lefts.get(i).copied().unwrap_or(0.0) + inset;
        let b = g.ov_y as f32 + bottom - inset;
        RECT { left: l as i32, top: (b - size + 2.0 * inset) as i32, right: (l + size - 2.0 * inset) as i32, bottom: b as i32 }
    }

    /// Screen rect of the pill shown while the dock is hidden.
    pub fn pill_screen_rect(&self) -> RECT {
        let p = self.pill_rect();
        let (x, y) = (self.geo.ov_x as f32, self.geo.ov_y as f32);
        RECT { left: (x + p.left) as i32, top: (y + p.top) as i32, right: (x + p.right) as i32, bottom: (y + p.bottom) as i32 }
    }

    pub fn set_pins(&mut self, specs: &[String]) {
        let mut items: Vec<Item> = Vec::new();
        for spec in specs {
            let it = make_pin(spec);
            if !items.iter().any(|x| x.key == it.key) {
                items.push(it);
            }
        }
        items.push(make_trash());
        self.press = None;
        let kbd = self.kbd_key();
        self.items = items;
        self.keep_kbd(kbd);
    }

    pub fn pin_specs(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|i| i.kind == Kind::Pinned && !i.leaving)
            .filter_map(|i| i.pin_spec())
            .collect()
    }

    pub fn configure(&mut self, g: &Gfx, mon: RECT, s: f32, icon_size: f32, mag: f32) {
        let mon_w = (mon.right - mon.left) as f32;
        let n = self.items.iter().filter(|i| !i.leaving).count().max(1) as f32;
        let sep = self.items.len() > 1 && self.items.iter().any(|i| i.kind == Kind::Trash);
        // Too many icons for the screen: shrink them (like macOS) instead of running off the edges.
        // Width at rest = base * (2*PAD_X padding + n icons + (n-1)*SPACING + SEP separator).
        let avail = (mon_w - 2.0 * (8.0 * s).round()).max(32.0);
        let per = 2.0 * PAD_X + n + (n - 1.0) * SPACING + if sep { SEP } else { 0.0 };
        let want = (icon_size * s).round().max(8.0);
        let fit = (avail / (per * 1.02)).floor();
        let base = want.min(fit).max(want.min((16.0 * s).round()));
        let mut geo = Geo {
            s,
            base,
            mag: mag.max(1.0),
            spacing: (base * SPACING).round(),
            padx: (base * PAD_X).round(),
            pad_top: (base * PAD_TOP).round(),
            pad_bottom: (base * PAD_BOTTOM).round(),
            sep_w: (base * SEP).round(),
            margin: (6.0 * s).round(),
            mon_w,
            ..Default::default()
        };
        geo.bg_h = base + geo.pad_top + geo.pad_bottom;
        // Concentric with the icon tiles (HIG): at these paddings `DOCK_PLATE` is the tile's
        // corner plus the room between tile and plate edge (test `plate_concentric`).
        geo.radius = (geo.bg_h * crate::ui::radii::DOCK_PLATE).round();
        let normal_w = geo.padx * 2.0 + n * (base + geo.spacing) + geo.sep_w;
        // Magnified icons widen the dock by ~2.6 icons x (mag - 1): keep that on the screen too.
        let room = (avail - normal_w).max(0.0);
        if base * (geo.mag - 1.0) * 2.6 > room {
            geo.mag = clampf(1.0 + room / (base * 2.6), 1.0, geo.mag);
        }
        set_label_geo(&mut geo);
        let grow = base * (geo.mag - 1.0) * 3.4;
        // Wide enough for the hidden-dock trigger strip (a quarter of the screen) as well.
        let hot_w = (mon_w * 0.25).max(normal_w + 40.0 * s);
        let ov_w = (normal_w + grow + 200.0 * s).max(hot_w + 4.0).min(mon_w).ceil() as i32;
        let lift = (base * (geo.mag - 1.0)).max(base * 0.55);
        let ov_h = (geo.margin + geo.bg_h + lift + geo.label_h + geo.label_tail + 30.0 * s).ceil() as i32;
        geo.ov_w = ov_w;
        geo.ov_h = ov_h;
        geo.ov_x = mon.left + ((mon_w as i32 - ov_w) / 2);
        geo.ov_y = mon.bottom - ov_h;
        self.geo = geo;
        if let Ok(f) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL) {
            let _ = unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
            self.label_fmt = f;
        }
        if let Ok(f) = g.text_format(base * 0.42, DWRITE_FONT_WEIGHT_SEMI_BOLD) {
            let _ = unsafe { f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
            self.letter_fmt = f;
        }
        let _ = self.surf.resize(ov_w, ov_h);
        self.redraw_all();
        self.host.invalidate();
        let (h, radius) = (self.geo.bg_h as i32, self.geo.radius);
        self.lens.configure(lens::Spec { mon, top: self.top_screen(), h, radius, s });
    }

    /// Where the liquid edge needs pure wallpaper: the glass at rest, widened by how far
    /// magnification can grow it (screen px).
    pub fn lens_zone(&self) -> RECT {
        let mut r = self.rest_bounds();
        let grow = (self.geo.base * (self.geo.mag - 1.0) * 1.4).ceil() as i32;
        r.left -= grow;
        r.right += grow;
        r
    }

    /// The dock background glass is baked once, then drawn as a 9-slice (left/right caps
    /// as-is, middle stretched) -> animation frames are very cheap.
    fn ensure_bg(&mut self, g: &Gfx, pal: &Palette) {
        // The whole look (not only dark + opacity): turning transparency off or a contrast theme
        // must re-bake it.
        let key = (pal.look_key(), self.geo.bg_h as u32);
        if matches!(&self.bg_cache, Some((_, _, _, k)) if *k == key) {
            return;
        }
        // Baked into a throw-away target: drawn directly, not through the chrome cache (an
        // entry for this target would keep it alive and never be hit again).
        let s = self.geo.s;
        let h = self.geo.bg_h;
        // Room for the depth shadow (`plate_light`).
        let pad = (26.0 * s).ceil();
        let cap = (glass_corner(self.geo.radius, f32::MAX, h) + 3.0 * s).ceil();
        let w0 = cap * 2.0 + 16.0;
        unsafe {
            let Ok(brt) = self.surf.rt.CreateCompatibleRenderTarget(
                Some(&D2D_SIZE_F { width: w0 + pad * 2.0, height: h + pad * 2.0 }),
                None,
                None,
                D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE,
            ) else {
                return;
            };
            brt.BeginDraw();
            brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let rect = rf(pad, pad, pad + w0, pad + h);
            // The face, contour and click fill as every clear glass; the Dock's own shadow and
            // specular edge instead of the generic ones (`plate_light`).
            let mut face = *pal;
            face.rim = 0.0;
            draw_glass_uncached(Glass::Clear, g, &brt, rect, self.geo.radius, s, &face, pal.glass, false);
            plate_light(g, &brt, rect, self.geo.radius, s, pal);
            if brt.EndDraw(None, None).is_ok() {
                if let Ok(b) = brt.GetBitmap() {
                    self.bg_cache = Some((b, pad, cap, key));
                }
            }
        }
    }

    unsafe fn draw_bg(&self, rt: &ID2D1RenderTarget, l: f32, t: f32, r: f32, b: f32) {
        let Some((bmp, pad, cap, _)) = &self.bg_cache else { return };
        let (pad, cap) = (*pad, *cap);
        let sz = bmp.GetSize();
        let (sw, sh) = (sz.width, sz.height);
        let (dt, db) = (t - pad, b + pad);
        let near = D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR;
        rt.DrawBitmap(bmp, Some(&rf(l - pad, dt, l + cap, db)), 1.0, near, Some(&rf(0.0, 0.0, pad + cap, sh)));
        if r - cap > l + cap {
            rt.DrawBitmap(bmp, Some(&rf(l + cap, dt, r - cap, db)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&rf(pad + cap, 0.0, sw - pad - cap, sh)));
        }
        rt.DrawBitmap(bmp, Some(&rf(r - cap, dt, r + pad, db)), 1.0, near, Some(&rf(sw - pad - cap, 0.0, sw, sh)));
    }

    fn ensure_label(&mut self, g: &Gfx, pal: &Palette, name: &str) {
        // The look and the scale (a DPI change resizes the capsule).
        let pk = pal_key(pal) ^ (self.geo.s.to_bits() as u64).rotate_left(17) ^ (self.geo.label_tail.to_bits() as u64).rotate_left(41);
        if let Some(i) = self.label_cache.iter().position(|(n, k, ..)| n == name && *k == pk) {
            let e = self.label_cache.remove(i);
            self.label_cache.insert(0, e);
            return;
        }
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        if let Some((b, lw, lh)) = bake_label(g, &rt, pal, &self.label_fmt, name, &self.geo) {
            self.label_cache.insert(0, (name.to_string(), pk, b, lw, lh));
            self.label_cache.truncate(8);
        }
    }

    fn width_of(&self, i: usize, scale: f32) -> f32 {
        self.geo.base * scale * self.items[i].appear
    }

    fn total_width(&self, scales: &[f32]) -> f32 {
        self.total_width_by(|i| scales[i])
    }

    /// `total_width` with item `i` at `scale(i)`.
    fn total_width_by(&self, scale: impl Fn(usize) -> f32) -> f32 {
        let g = &self.geo;
        let mut x = g.padx * 2.0;
        let n = self.items.len();
        for i in 0..n {
            if self.items[i].kind == Kind::Trash && i > 0 {
                x += g.sep_w;
            }
            x += self.width_of(i, scale(i));
            if i + 1 < n {
                x += g.spacing * self.items[i].appear;
            }
        }
        x
    }

    /// The background's left edge and width at rest (`layout` of all 1.0, without its
    /// allocations: the hidden dock's trigger asks on every mouse move).
    fn rest_span(&self) -> (f32, f32) {
        let total = self.total_width_by(|_| 1.0).round();
        (((self.geo.ov_w as f32 - total) / 2.0).floor(), total)
    }

    fn layout(&self, scales: &[f32]) -> (Vec<f32>, f32, f32, Option<f32>) {
        let g = &self.geo;
        let total = self.total_width(scales).round();
        let bg_left = ((g.ov_w as f32 - total) / 2.0).floor();
        let mut x = bg_left + g.padx;
        let mut lefts = Vec::with_capacity(self.items.len());
        let mut sep = None;
        let n = self.items.len();
        for i in 0..n {
            if self.items[i].kind == Kind::Trash && i > 0 {
                sep = Some(x - g.spacing / 2.0 + g.sep_w / 2.0);
                x += g.sep_w;
            }
            lefts.push(x);
            x += self.width_of(i, scales[i]);
            if i + 1 < n {
                x += g.spacing * self.items[i].appear;
            }
        }
        (lefts, bg_left, total, sep)
    }

    fn intro_offset(&self) -> f32 {
        match self.intro {
            Some(t0) => {
                let t = t0.elapsed().as_secs_f32() / 0.42;
                (1.0 - ease_out(t)) * (self.geo.bg_h + self.geo.margin + 14.0 * self.geo.s)
            }
            None => 0.0,
        }
    }

    fn bg_bottom(&self) -> f32 {
        (self.geo.ov_h as f32 - self.geo.margin + self.intro_offset() + self.hide_offset()).round()
    }

    fn targets(&self) -> Vec<f32> {
        let n = self.items.len();
        let g = &self.geo;
        let Some((mx, _)) = self.mouse else { return vec![1.0; n] };
        if g.mag <= 1.001 || self.wants_hidden() {
            return vec![1.0; n];
        }
        let (lefts, _, _, _) = self.layout(&vec![1.0; n]);
        let range = g.base * 2.6;
        lefts
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let c = l + self.width_of(i, 1.0) / 2.0;
                let d = ((c - mx).abs() / range).min(1.0);
                let w = (d * std::f32::consts::FRAC_PI_2).cos();
                1.0 + (g.mag - 1.0) * w * w
            })
            .collect()
    }

    fn hit(&self, x: f32, y: f32) -> Option<usize> {
        if self.wants_hidden() {
            return None;
        }
        let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
        let (lefts, bg_left, total, _) = self.layout(&scales);
        let bb = self.bg_bottom();
        let maxs = scales.iter().cloned().fold(1.0f32, f32::max);
        let top = bb - self.geo.pad_bottom - self.geo.base * maxs - 4.0 * self.geo.s;
        if x < bg_left || x > bg_left + total || y < top || y > self.geo.ov_h as f32 {
            return None;
        }
        let half = self.geo.spacing / 2.0;
        for (i, l) in lefts.iter().enumerate() {
            if self.items[i].leaving {
                continue;
            }
            let w = self.width_of(i, scales[i]);
            if x >= l - half - 0.5 && x <= l + w + half + 0.5 {
                return Some(i);
            }
        }
        None
    }

    pub fn find_by_hwnd(&self, hwnd: HWND) -> Option<usize> {
        self.items.iter().position(|it| it.windows.contains(&hwnd))
    }

    /// Screen center-x and screen top edge of an item — for placing menus.
    pub fn item_anchor(&self, i: usize) -> (i32, i32) {
        let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
        let (lefts, _, _, _) = self.layout(&scales);
        let top = self.bg_bottom() - self.geo.bg_h;
        let Some(l) = lefts.get(i) else { return (self.geo.ov_x + self.geo.ov_w / 2, self.geo.ov_y + top as i32) };
        let w = self.width_of(i, scales[i]);
        (self.geo.ov_x + (l + w / 2.0) as i32, self.geo.ov_y + top as i32)
    }

    pub fn top_screen(&self) -> i32 {
        self.geo.ov_y + (self.geo.ov_h as f32 - self.geo.margin - self.geo.bg_h) as i32
    }

    // ------------------------------------------------------------ running windows

    /// Re-map windows to items. true = an item appeared/disappeared (animation must run).
    /// Never touches a press/drag in progress (items are tracked by key, not index).
    pub fn apply_windows(&mut self, wins: Vec<RunWin>) -> bool {
        let kbd = self.kbd_key();
        for it in &mut self.items {
            it.windows.clear();
        }
        let mut changed = false;
        for w in wins {
            let id = w.hwnd.0 as isize;
            if !self.seen.contains_key(&id) {
                self.seen.insert(id, self.seen_next);
                self.seen_next += 1;
            }
            let idx = self
                .items
                .iter()
                .position(|it| it.key == w.key && it.kind != Kind::Trash)
                .or_else(|| {
                    let n = w.name.to_lowercase();
                    self.items.iter().position(|it| it.kind == Kind::Pinned && !n.is_empty() && it.alt == n)
                });
            match idx {
                Some(i) => {
                    let it = &mut self.items[i];
                    it.windows.push(w.hwnd);
                    if it.leaving {
                        it.leaving = false;
                        changed = true;
                    }
                }
                None => {
                    let mut it = Item::new(Kind::Running, w.key, w.name, w.launch, w.icon_src);
                    it.windows.push(w.hwnd);
                    it.appear = 0.0;
                    let pos = self.items.iter().position(|x| x.kind == Kind::Trash).unwrap_or(self.items.len());
                    self.items.insert(pos, it);
                    changed = true;
                }
            }
        }
        let now = Instant::now();
        for it in &mut self.items {
            if it.kind == Kind::Running && it.windows.is_empty() && !it.leaving {
                it.leaving = true;
                changed = true;
            }
            if let Some((start, dur, until_running)) = it.bounce {
                if until_running && !it.windows.is_empty() {
                    // The app is up: finish the current hop instead of freezing mid-air.
                    let t = (now - start).as_secs_f32();
                    let end = ((t / BOUNCE_PERIOD).floor() + 1.0) * BOUNCE_PERIOD;
                    it.bounce = Some((start, end.min(dur), false));
                }
            }
            if it.windows.is_empty() {
                it.attention = false;
                it.attention_queued = false;
            }
        }
        // Forget windows that are gone.
        let live: std::collections::HashSet<isize> = self.items.iter().flat_map(|it| it.windows.iter().map(|h| h.0 as isize)).collect();
        self.seen.retain(|k, _| live.contains(k));
        self.refresh_trash(false);
        self.keep_kbd(kbd);
        changed
    }

    /// The window to bring up when the app's icon is clicked while it is already active:
    /// the one after `current` in a stable (first-seen) order, wrapping — repeated clicks
    /// cycle through all of the app's windows.
    pub fn next_window(&self, i: usize, current: &[HWND]) -> Option<HWND> {
        let it = self.items.get(i)?;
        let mut v = it.windows.clone();
        if v.is_empty() {
            return None;
        }
        v.sort_by_key(|h| self.seen.get(&(h.0 as isize)).copied().unwrap_or(u64::MAX));
        let pos = v.iter().position(|h| current.contains(h)).unwrap_or(v.len() - 1);
        Some(v[(pos + 1) % v.len()])
    }

    /// Bounce an item. `attention` = a window is flashing (bounces a few times, once per
    /// request, never while hidden); otherwise launch feedback (until a window appears).
    /// Returns true when something must be redrawn.
    pub fn start_bounce(&mut self, i: usize, attention: bool) -> bool {
        // Reduce Motion (HIG): no hops. Attention still shows as the larger orange dot.
        let hidden = self.wants_hidden() || crate::ui::appearance::reduce_motion();
        let Some(it) = self.items.get_mut(i) else { return false };
        if attention {
            if it.attention {
                // Already asked (FlashWindow repeats HSHELL_FLASH): no restart.
                return false;
            }
            it.attention = true;
            if it.bounce.is_some() {
                // A launch bounce (or a finishing hop) is running: the dot turns orange now,
                // the attention hops follow when it ends (see `tick`).
                it.attention_queued = !hidden;
            } else if !hidden {
                it.bounce = Some((Instant::now(), ATTENTION_HOPS * BOUNCE_PERIOD, false));
            }
            true
        } else {
            if hidden {
                return false;
            }
            it.bounce = Some((Instant::now(), LAUNCH_HOPS * BOUNCE_PERIOD, true));
            true
        }
    }

    /// Item `i` is bouncing because it was just launched and has no window yet.
    pub fn launching(&self, i: usize) -> bool {
        self.items.get(i).is_some_and(|it| matches!(it.bounce, Some((_, _, true))))
    }

    /// The app owning `hwnd` became active: its attention request is answered.
    pub fn stop_attention_for(&mut self, hwnd: HWND) -> bool {
        match self.find_by_hwnd(hwnd) {
            Some(i) => self.stop_attention(i),
            None => false,
        }
    }

    /// Clear item `i`'s attention request (the current hop finishes). true = redraw needed.
    pub fn stop_attention(&mut self, i: usize) -> bool {
        let Some(it) = self.items.get_mut(i) else { return false };
        if !it.attention {
            return false;
        }
        it.attention = false;
        it.attention_queued = false;
        if let Some((start, dur, false)) = it.bounce {
            let t = start.elapsed().as_secs_f32();
            let end = ((t / BOUNCE_PERIOD).floor() + 1.0) * BOUNCE_PERIOD;
            it.bounce = Some((start, end.min(dur), false));
        }
        true
    }

    pub fn start_intro(&mut self) {
        // Reduce Motion (HIG): no slide-in, the dock is simply there.
        self.intro = if crate::ui::appearance::reduce_motion() { None } else { Some(Instant::now()) };
    }

    // ------------------------------------------------------------ icons (background loader)

    /// Take finished icon loads. true = something new arrived (render the dock).
    pub fn collect_icons(&mut self) -> bool {
        let mut any = false;
        for r in self.loader.drain() {
            let sizes: Vec<i32> = r.px.iter().map(|(s, _)| *s).collect();
            let sig = load_sig(&r.req, &sizes, r.light);
            let failed = r.px.iter().all(|(_, p)| p.is_none());
            for it in self.items.iter_mut().filter(|it| it.request_src() == r.req) {
                if it.icon_pending.as_deref() == Some(sig.as_str()) {
                    it.icon_pending = None;
                }
                if failed {
                    it.icon_failed = Some(sig.clone());
                    any = true;
                    continue;
                }
                // Same state, and the tiles were baked from exactly this load with the wanted
                // look (palette, shape): keep them. Anything else (theme/shape/size change) bakes.
                let current = it.tile_sig == it.want_sig && it.tile_sig.strip_prefix(sig.as_str()).is_some_and(|rest| rest.starts_with('|'));
                if it.kind == Kind::Trash && it.icon_src == r.src && it.tile_small.is_some() && current {
                    continue;
                }
                it.icon_src = r.src.clone();
                it.px = Some((sig.clone(), r.px.clone()));
                any = true;
            }
        }
        any
    }

    /// Ask for the Recycle Bin state (empty/full icon) — off the UI thread, at most every 1.5 s
    /// unless `force`.
    pub fn refresh_trash(&mut self, force: bool) {
        if !force && self.trash_checked.map(|t| t.elapsed().as_secs_f32() < 1.5).unwrap_or(false) {
            return;
        }
        let Some(i) = self.items.iter().position(|it| it.kind == Kind::Trash) else { return };
        if self.items[i].tile_small.is_none() || self.items[i].icon_pending.is_some() {
            // Not loaded yet (the first render requests it anyway), or a query is still
            // unanswered: at most one in flight.
            return;
        }
        self.trash_checked = Some(Instant::now());
        let sizes = self.icon_sizes();
        let sig = load_sig(icons::TRASH_QUERY, &sizes, false);
        self.items[i].icon_pending = Some(sig);
        self.loader.request(icons::TRASH_QUERY, sizes);
    }

    fn icon_sizes(&self) -> Vec<i32> {
        let base = self.geo.base as i32;
        if self.geo.mag > 1.05 {
            vec![base, (self.geo.base * self.geo.mag).round() as i32]
        } else {
            vec![base]
        }
    }

    // ------------------------------------------------------------ input

    /// Pointer moved. true = a drag just started (the caller should capture the mouse).
    pub fn on_move(&mut self, x: f32, y: f32) -> bool {
        self.mouse = Some((x, y));
        let s = self.geo.s;
        let mut started = false;
        let Some(p) = &mut self.press else { return false };
        p.x = x;
        p.y = y;
        if !p.dragging {
            if (x - p.x0).hypot(y - p.y0) < 6.0 * s {
                return false;
            }
            let key = p.key.clone();
            match self.index_of(&key) {
                Some(i) if self.items[i].kind != Kind::Trash && !self.items[i].leaving => {}
                _ => return false,
            }
            if let Some(p) = &mut self.press {
                p.dragging = true;
            }
            started = true;
        }
        self.drag_moved = true;
        self.drag_reorder();
        started
    }

    pub fn dragging(&self) -> bool {
        self.press.as_ref().map(|p| p.dragging).unwrap_or(false)
    }

    /// A freshly loaded icon is fading in (baked during a render): the animation loop must
    /// run until it is done, whatever triggered that render.
    pub fn icon_fading(&self) -> bool {
        self.items.iter().any(|it| it.icon_fade.is_some())
    }

    /// Dragged far enough above the dock to be removed on release (pinned icons only)?
    fn drag_removes(&self) -> bool {
        let Some(p) = &self.press else { return false };
        p.dragging && p.y0 - p.y > 1.5 * self.geo.base && self.index_of(&p.key).map(|i| self.items[i].kind == Kind::Pinned).unwrap_or(false)
    }

    /// How far the dragged icon follows the pointer upward, kept inside the overlay (with room
    /// for the "Remove" label above it while it would be removed).
    fn drag_lift(&self, size: f32, bb: f32) -> f32 {
        let Some(p) = &self.press else { return 0.0 };
        let reserve = if self.drag_removes() { self.geo.label_h + 12.0 * self.geo.s } else { 0.0 };
        (p.y0 - p.y).max(0.0).min((bb - self.geo.pad_bottom - size - 2.0 - reserve).max(0.0))
    }

    /// Move the dragged icon to the slot under the pointer; neighbours slide out of the way.
    fn drag_reorder(&mut self) {
        let Some(p) = &self.press else { return };
        if !p.dragging {
            return;
        }
        let key = p.key.clone();
        let Some(i) = self.index_of(&key) else { return };
        // The slots as drawn (magnified): `grab` was taken in the same layout.
        let scales: Vec<f32> = self.items.iter().map(|it| it.scale).collect();
        let (lefts, _, _, _) = self.layout(&scales);
        let center = p.x - p.grab + self.width_of(i, scales[i]) / 2.0;
        let others = (0..self.items.len()).filter(|&j| j != i && self.items[j].kind != Kind::Trash);
        let k = slot_at(others.map(|j| lefts[j] + self.width_of(j, scales[j]) / 2.0), center);
        if k == i {
            return;
        }
        let old: HashMap<String, f32> = self.items.iter().zip(&lefts).map(|(it, l)| (it.key.clone(), *l)).collect();
        let kbd = self.kbd_key();
        let it = self.items.remove(i);
        let trash = self.items.iter().position(|x| x.kind == Kind::Trash).unwrap_or(self.items.len());
        self.items.insert(k.min(trash), it);
        self.keep_kbd(kbd);
        // Each item keeps its scale: the neighbours slide from where they were drawn.
        let scales: Vec<f32> = self.items.iter().map(|it| it.scale).collect();
        let (lefts, _, _, _) = self.layout(&scales);
        for (it, l) in self.items.iter_mut().zip(&lefts) {
            if it.key != key {
                if let Some(o) = old.get(&it.key) {
                    it.xoff += o - l;
                }
            }
        }
        if let Some(p) = &mut self.press {
            p.moved = true;
        }
    }

    /// End a drag without a drop (capture lost, dock hidden): the icon settles into its slot.
    /// Returns true when the order changed (persist it).
    pub fn cancel_drag(&mut self) -> bool {
        let Some(p) = self.press.take() else { return false };
        if !p.dragging {
            return false;
        }
        self.settle_dragged(&p);
        if p.moved {
            self.order_dirty = true;
        }
        p.moved
    }

    /// The dragged icon eases from where it was dropped into its slot.
    fn settle_dragged(&mut self, p: &Press) {
        let Some(i) = self.index_of(&p.key) else { return };
        let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
        let (lefts, _, _, _) = self.layout(&scales);
        let it = &mut self.items[i];
        it.xoff = (p.x - p.grab) - lefts[i];
        it.yoff = (p.y0 - p.y).max(0.0);
    }

    /// A drag changed the order since the last call (save `pin_specs()`).
    pub fn take_order_dirty(&mut self) -> bool {
        std::mem::take(&mut self.order_dirty)
    }

    pub fn on_leave(&mut self) {
        self.mouse = None;
        self.tracking = false;
        self.cancel_drag();
        self.press = None;
    }

    pub fn on_down(&mut self, x: f32, y: f32) {
        self.press = self.hit(x, y).map(|i| {
            let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
            let (lefts, _, _, _) = self.layout(&scales);
            Press { key: self.items[i].key.clone(), x0: x, y0: y, grab: x - lefts[i], x, y, dragging: false, moved: false }
        });
    }

    pub fn on_up(&mut self, x: f32, y: f32) -> DockUp {
        let removes = self.drag_removes();
        let Some(p) = self.press.take() else { return DockUp::None };
        if p.dragging {
            self.settle_dragged(&p);
            let Some(i) = self.index_of(&p.key) else { return DockUp::None };
            if removes {
                // Poof: it fades out where it was dropped.
                return DockUp::Remove(i);
            }
            // A running app dropped among the pinned ones is kept in the dock.
            if self.items[i].kind == Kind::Running && self.items[i].pin_spec().is_some() && self.items[i + 1..].iter().any(|x| x.kind == Kind::Pinned) {
                self.items[i].kind = Kind::Pinned;
                // An app that quit while being dragged was fading out: as a pin it stays
                // (otherwise pin_specs() skips it and tick() removes it).
                self.items[i].leaving = false;
                self.items[i].appear = 1.0;
                return DockUp::Reordered;
            }
            if p.moved {
                return DockUp::Reordered;
            }
            // Barely moved and released on the same icon: a (shaky) click after all.
            if (x - p.x0).hypot(y - p.y0) < self.geo.base * 0.4 && self.hit(x, y) == Some(i) {
                return DockUp::Click(i);
            }
            return DockUp::None;
        }
        match self.hit(x, y) {
            Some(h) if self.items[h].key == p.key => DockUp::Click(h),
            _ => DockUp::None,
        }
    }

    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        self.hit(x, y)
    }

    /// Files dragged over the dock at (x, y): the item under the pointer with how far across
    /// it the pointer is (0..1), and the slot a new pin would take there (an index into
    /// `items`, never past the pinned ones). None = not over the dock.
    pub fn drop_spot(&self, x: f32, y: f32) -> Option<(Option<(usize, f32)>, usize)> {
        if self.wants_hidden() {
            return None;
        }
        let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
        let (lefts, bg_left, total, _) = self.layout(&scales);
        let maxs = scales.iter().cloned().fold(1.0f32, f32::max);
        let top = self.bg_bottom() - self.geo.pad_bottom - self.geo.base * maxs - 4.0 * self.geo.s;
        if x < bg_left || x > bg_left + total || y < top || y > self.geo.ov_h as f32 {
            return None;
        }
        let over = self.hit(x, y).map(|i| (i, ((x - lefts[i]) / self.width_of(i, scales[i]).max(1.0)).clamp(0.0, 1.0)));
        let pinned_end = self.items.iter().rposition(|it| it.kind == Kind::Pinned).map(|p| p + 1).unwrap_or(0);
        let slot = (0..self.items.len())
            .find(|&j| self.items[j].kind != Kind::Trash && lefts[j] + self.width_of(j, scales[j]) / 2.0 >= x)
            .unwrap_or(self.items.len())
            .min(pinned_end);
        Some((over, slot))
    }

    /// Pin `spec` (an exe, a shortcut or a folder dropped on the dock) in front of item `at`.
    /// An item already in the dock for it moves there instead. Returns the slot after it.
    pub fn insert_pin(&mut self, spec: &str, at: usize) -> usize {
        let kbd = self.kbd_key();
        let r = self.insert_pin_at(spec, at);
        self.keep_kbd(kbd);
        r
    }

    fn insert_pin_at(&mut self, spec: &str, at: usize) -> usize {
        let mut it = make_pin(spec);
        let at = at.min(self.items.iter().position(|x| x.kind == Kind::Trash).unwrap_or(self.items.len()));
        match self.index_of(&it.key) {
            Some(i) => {
                let mut old = self.items.remove(i);
                old.kind = Kind::Pinned;
                old.leaving = false;
                let at = if i < at { at - 1 } else { at };
                self.items.insert(at, old);
                at + 1
            }
            None => {
                it.appear = 0.0;
                self.items.insert(at, it);
                at + 1
            }
        }
    }

    pub fn sync_mouse(&mut self) {
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let x = (p.x - self.geo.ov_x) as f32;
            let y = (p.y - self.geo.ov_y) as f32;
            let inside = x >= 0.0 && y >= 0.0 && x < self.geo.ov_w as f32 && y < self.geo.ov_h as f32 && self.hit(x, y).is_some();
            if !inside {
                self.on_leave();
            }
        }
    }

    // ------------------------------------------------------------ animation

    /// Advance the animation. Returns (still moving, structure changed).
    pub fn tick(&mut self) -> (bool, bool) {
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().clamp(0.0, 0.05);
        self.last_tick = now;
        let targets = self.targets();
        // Springs (motion.rs): magnification follows the pointer closely without the kinks
        // of an exponential chase; icons appearing, leaving and sliding settle smoothly.
        let mag = crate::ui::motion::smooth(0.16);
        let pop = crate::ui::motion::smooth(0.34);
        let slide = crate::ui::motion::Curve::new(0.36, 0.08).tamed();
        let hidden = self.wants_hidden();
        let dragged = self.press.as_ref().filter(|p| p.dragging).map(|p| p.key.clone());
        let mut moving = std::mem::take(&mut self.drag_moved);
        for (it, t) in self.items.iter_mut().zip(targets) {
            let [vs, va, vx, vy] = &mut it.vel;
            moving |= crate::ui::motion::step(&mut it.scale, vs, t, mag, dt, 0.001);
            let ta = if it.leaving { 0.0 } else { 1.0 };
            moving |= crate::ui::motion::step(&mut it.appear, va, ta, pop, dt, 0.002);
            it.appear = it.appear.max(0.0);
            // Slide offsets spring back (a removed icon stays where it was dropped while it fades).
            if dragged.as_deref() == Some(it.key.as_str()) {
                *vx = 0.0;
                *vy = 0.0;
            } else if !it.leaving {
                moving |= crate::ui::motion::step(&mut it.xoff, vx, 0.0, slide, dt, 0.25);
                moving |= crate::ui::motion::step(&mut it.yoff, vy, 0.0, slide, dt, 0.25);
            }
            if let Some((start, dur, _)) = it.bounce {
                if hidden || (now - start).as_secs_f32() > dur {
                    it.bounce = None;
                    // An attention request that came in during this bounce gets its hops now.
                    if std::mem::take(&mut it.attention_queued) && it.attention && !hidden {
                        it.bounce = Some((now, ATTENTION_HOPS * BOUNCE_PERIOD, false));
                    }
                }
                moving = true;
            }
            if let Some(t0) = it.icon_fade {
                if (now - t0).as_secs_f32() >= ICON_FADE {
                    it.icon_fade = None;
                }
                moving = true;
            }
        }
        if let Some(t0) = self.intro {
            if t0.elapsed().as_secs_f32() > 0.42 {
                self.intro = None;
            }
            moving = true;
        }
        if let Some(t0) = self.hide_start {
            let dur = if self.hide_to < self.hide_from { SHOW_SECS } else { HIDE_SECS };
            if t0.elapsed().as_secs_f32() >= dur {
                self.hide_start = None;
            }
            moving = true;
        }
        // Liquid edge: shown only while the dock rests (fades over 200 ms, then no frames).
        let rest = self.hide_start.is_none() && !self.wants_hidden() && self.intro.is_none();
        moving |= self.lens.step(dt, rest);
        let before = self.items.len();
        if self.items.iter().any(|it| it.leaving && it.appear <= 0.004) {
            let pressed = self.press.as_ref().map(|p| p.key.clone());
            let kbd = self.kbd_key();
            self.items.retain(|it| !(it.leaving && it.appear <= 0.004) || pressed.as_deref() == Some(it.key.as_str()));
            self.keep_kbd(kbd);
        }
        (moving, before != self.items.len())
    }

    pub fn reset_clock(&mut self) {
        self.last_tick = Instant::now();
    }

    // ------------------------------------------------------------ icon -> tile

    /// `tiled`: an app icon in uniform mode; the Trash, folders and documents keep their own
    /// shape (macOS 26/27 puts only app icons on the squircle).
    fn bake(&self, g: &Gfx, pal: &Palette, px: &Pixels, tile: f32, tiled: bool) -> Option<ID2D1Bitmap> {
        if tiled {
            // Uniform: every app icon on the same squircle tile (macOS 26/27).
            return apptile::bake(g, &self.surf.rt, &apptile::Look::new(pal), px, tile);
        }
        let m = (tile * TILE_MARGIN).ceil();
        let canvas = tile + m * 2.0;
        unsafe {
            let brt = self
                .surf
                .rt
                .CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: canvas, height: canvas }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE)
                .ok()?;
            // Uniform mode: the Trash and folders follow the icon style too (Clear, Tinted).
            let styled = if self.squircle { apptile::restyle(px, &apptile::Look::new(pal)) } else { None };
            let icon = icons::to_bitmap(&brt, styled.as_ref().unwrap_or(px))?;
            let (bx0, by0, bx1, by1) = px.bbox;
            let src = rf(bx0 as f32, by0 as f32, bx1 as f32, by1 as f32);
            let (bw, bh) = ((bx1 - bx0) as f32, (by1 - by0) as f32);
            // Icons are shown as-is (no "white box"), inside a grid like macOS.
            let vis = tile * (1.0 - 2.0 * ICON_INSET);
            let (cx, cy) = (m + tile / 2.0, m + tile / 2.0);
            let px1 = (tile / 64.0).max(0.75);
            brt.BeginDraw();
            brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            let brush = brt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None).ok()?;
            if px.full {
                // Filled square icon: clip it into a squircle (the macOS icon shape).
                let (l, t, r, b) = (cx - vis / 2.0, cy - vis / 2.0, cx + vis / 2.0, cy + vis / 2.0);
                let radius = crate::ui::radii::icon(vis);
                soft_shadow(&brt, &brush, rf(l + vis * 0.03, t + vis * 0.05, r - vis * 0.03, b), radius, px1 * 0.8, 0.55 * pal.shadow, vis * 0.02);
                let geom = g.squircle(l, t, r, b, if self.squircle { radius } else { vis * 0.04 })?;
                with_clip(&brt, &geom, || {
                    brt.DrawBitmap(&icon, Some(&rf(l - 0.5, t - 0.5, r + 0.5, b + 0.5)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
                });
                // Thin glass edge, like Liquid Glass icons.
                if let Some(rim) = linear(
                    &brt,
                    pt(0.0, t),
                    pt(0.0, b),
                    &[(0.0, col(1.0, 1.0, 1.0, 0.45)), (0.45, col(1.0, 1.0, 1.0, 0.04)), (1.0, col(1.0, 1.0, 1.0, 0.14))],
                ) {
                    brt.DrawGeometry(&geom, &rim, px1, None);
                }
            } else {
                // Free-form icon: the shadow follows its silhouette (opacity mask).
                let k = vis / bw.max(bh).max(1.0);
                let (dw, dh) = (bw * k, bh * k);
                let dest = rf(cx - dw / 2.0, cy - dh / 2.0, cx + dw / 2.0, cy + dh / 2.0);
                brt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
                let blur = tile * 0.03;
                let dy = tile * 0.022;
                let ring: [(f32, f32); 13] = [
                    (0.0, 0.0),
                    (1.0, 0.0),
                    (-1.0, 0.0),
                    (0.0, 1.0),
                    (0.0, -1.0),
                    (0.7, 0.7),
                    (-0.7, 0.7),
                    (0.7, -0.7),
                    (-0.7, -0.7),
                    (2.0, 0.0),
                    (-2.0, 0.0),
                    (0.0, 2.0),
                    (0.0, -1.6),
                ];
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.05 * pal.shadow));
                for (ox, oy) in ring {
                    let d = rf(dest.left + ox * blur, dest.top + dy + oy * blur, dest.right + ox * blur, dest.bottom + dy + oy * blur);
                    brt.FillOpacityMask(&icon, &brush, D2D1_OPACITY_MASK_CONTENT_GRAPHICS, Some(&d), Some(&src));
                }
                brt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                brt.DrawBitmap(&icon, Some(&dest), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, Some(&src));
            }
            brt.EndDraw(None, None).ok()?;
            brt.GetBitmap().ok()
        }
    }

    /// Bake delivered icons; ask the loader for missing/outdated ones (never blocks).
    fn ensure_tiles(&mut self, g: &Gfx, pal: &Palette) {
        // Also picks up results whose notification got lost (e.g. posted before startup ended).
        self.collect_icons();
        // Nothing delivered and nothing that decides the tiles changed since the last pass:
        // skip the per-item signature strings (this runs on every magnification frame).
        let key = self.tiles_key(pal);
        if self.tiles_done == Some(key) && self.items.iter().all(|it| it.px.is_none()) {
            return;
        }
        self.tiles_done = None;
        let sizes = self.icon_sizes();
        let (base, big) = (self.geo.base, (self.geo.base * self.geo.mag).round());
        let now = Instant::now();
        let light = self.squircle && !pal.dark && matches!(apptile::style(), crate::config::WidgetStyle::Default | crate::config::WidgetStyle::Clear);
        icons::set_light_tiles(light);
        for i in 0..self.items.len() {
            let load = load_sig(self.items[i].request_src(), &sizes, light);
            let want = format!("{load}|{}|{}", tile_look(pal), self.squircle);
            let tiled = self.squircle && self.items[i].kind != Kind::Trash && apptile::is_app(&self.items[i].icon_src);
            if let Some((sig, px)) = self.items[i].px.take() {
                let first = self.items[i].tile_small.is_none() && self.items[i].tile_big.is_none();
                let mut small = None;
                let mut large = None;
                for (sz, p) in &px {
                    let Some(p) = p else { continue };
                    if *sz as f32 >= big - 0.5 && self.geo.mag > 1.05 && sizes.len() > 1 {
                        large = self.bake(g, pal, p, big, tiled);
                    } else {
                        small = self.bake(g, pal, p, base, tiled);
                    }
                }
                if small.is_none() {
                    // Only the big image came back: use it for the small tile too.
                    if let Some(p) = px.iter().rev().find_map(|(_, p)| p.as_ref()) {
                        small = self.bake(g, pal, p, base, tiled);
                    }
                }
                let it = &mut self.items[i];
                let baked = format!("{sig}|{}|{}", tile_look(pal), self.squircle);
                if small.is_some() {
                    // A new bitmap may reuse an old one's address: the next frame goes whole.
                    self.shown = None;
                    it.tile_small = small;
                    it.tile_big = large;
                    it.tile_sig = baked;
                    it.icon_failed = None;
                    if first {
                        it.icon_fade = Some(now);
                    }
                } else {
                    // Couldn't be baked: don't ask for it again with this look (no load loop);
                    // another theme, style, shape or scale tries again.
                    it.icon_failed = Some(baked);
                }
            }
            let it = &mut self.items[i];
            if it.tile_sig == want {
                it.want_sig = want;
                continue;
            }
            it.want_sig = want;
            // One request per item at a time: a load still in flight (even for older sizes)
            // is answered first; its result is re-checked against `want` on the next render.
            // (Failed: a load that came back empty, or a bake with this very look.)
            let failed = it.icon_failed.as_deref().is_some_and(|f| f == load || f == it.want_sig);
            if it.icon_pending.is_none() && !failed {
                it.icon_failed = None;
                it.icon_pending = Some(load);
                let src = it.request_src().to_string();
                if src.is_empty() {
                    it.icon_failed = it.icon_pending.take();
                    continue;
                }
                if it.kind == Kind::Trash {
                    self.trash_checked = Some(now);
                }
                self.loader.request(&src, sizes.clone());
            }
        }
        self.tiles_done = Some(self.tiles_key(pal));
    }

    /// Hash of what `ensure_tiles` decides from: look, shape, sizes, and per item its source
    /// and load state (no allocation).
    fn tiles_key(&self, pal: &Palette) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (tile_look(pal), self.squircle, self.geo.base.to_bits(), self.geo.mag.to_bits(), self.items.len()).hash(&mut h);
        for it in &self.items {
            (it.request_src(), &it.tile_sig, it.icon_pending.is_some(), it.icon_failed.is_some()).hash(&mut h);
        }
        h.finish()
    }

    // ------------------------------------------------------------ render

    /// Icon placeholder: a neutral glass tile with the app's initial while the image loads,
    /// a coloured one when the app has no icon at all.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_placeholder(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, it: &Item, dest: D2D_RECT_F, size: f32, opacity: f32) {
        let i = size * ICON_INSET;
        let dest = rf(dest.left + i, dest.top + i, dest.right - i, dest.bottom - i);
        let loading = it.icon_failed.is_none();
        if let Some(geom) = g.squircle(dest.left, dest.top, dest.right, dest.bottom, size * 0.2) {
            if loading {
                let base = if pal.dark { col(1.0, 1.0, 1.0, 0.16 * opacity) } else { col(1.0, 1.0, 1.0, 0.55 * opacity) };
                let low = if pal.dark { col(1.0, 1.0, 1.0, 0.07 * opacity) } else { col(1.0, 1.0, 1.0, 0.30 * opacity) };
                if let Some(grad) = linear(rt, pt(0.0, dest.top), pt(0.0, dest.bottom), &[(0.0, base), (1.0, low)]) {
                    rt.FillGeometry(&geom, &grad, None);
                }
                brush.SetColor(&col(1.0, 1.0, 1.0, 0.35 * opacity));
                rt.DrawGeometry(&geom, brush, (size / 64.0).max(0.75), None);
            } else {
                let h = it.name.bytes().fold(7u32, |a, c| a.wrapping_mul(31).wrapping_add(c as u32));
                let (r, gg, b) = hsv((h % 360) as f32 / 360.0, 0.55, 0.85);
                if let Some(grad) = linear(rt, pt(0.0, dest.top), pt(0.0, dest.bottom), &[(0.0, col(r, gg, b, opacity)), (1.0, col(r * 0.7, gg * 0.7, b * 0.7, opacity))]) {
                    rt.FillGeometry(&geom, &grad, None);
                }
            }
        }
        let c = if loading { with_a(pal.text, pal.text.a * 0.55 * opacity) } else { col(1.0, 1.0, 1.0, 0.95 * opacity) };
        brush.SetColor(&c);
        // (On the stack: this runs per item and frame while icons load.)
        let mut buf = [0u16; 6];
        let mut n = 0;
        for c in it.name.chars().next().unwrap_or('?').to_uppercase() {
            n += c.encode_utf16(&mut buf[n..]).len();
        }
        rt.DrawText(&buf[..n], &self.letter_fmt, &dest, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        crate::ui::motion::prof_phase(crate::ui::motion::PH_RENDER, || self.render_inner(g, pal));
    }

    /// The next frame is drawn and sent whole.
    pub fn redraw_all(&mut self) {
        self.shown = None;
    }

    fn render_inner(&mut self, g: &Gfx, pal: &Palette) {
        self.ensure_tiles(g, pal);
        self.ensure_bg(g, pal);
        let hovered = self.mouse.and_then(|(x, y)| self.hit(x, y)).or(self.kbd.filter(|&i| i < self.items.len()));
        let removing = self.drag_removes();
        let dragged = self.press.as_ref().filter(|p| p.dragging).and_then(|p| self.index_of(&p.key));
        let show_label = hovered.filter(|&i| self.press.is_none() && self.items[i].bounce.is_none() && !self.preview_open);
        let label_text = if removing {
            Some("Remove".to_string())
        } else {
            show_label.map(|i| self.items[i].name.clone())
        };
        if let Some(t) = &label_text {
            self.ensure_label(g, pal, t);
        }
        let scales: Vec<f32> = self.items.iter().map(|i| i.scale).collect();
        let (lefts, bg_left, total, sep) = self.layout(&scales);
        let bb = self.bg_bottom();
        let f = Frame {
            hovered,
            removing,
            dragged,
            show_label,
            label_text,
            lefts,
            bg_left,
            total,
            sep,
            bb,
            bt: bb - self.geo.bg_h,
            maxs: scales.iter().cloned().fold(1.0f32, f32::max),
            now: Instant::now(),
            hv: self.hide_value(),
            attention: self.items.iter().any(|it| it.attention),
        };
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let Ok(brush) = (unsafe { rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None) }) else { return };

        // What this frame shows, compared with the last frame sent: only the area that differs
        // is drawn again and pushed to the window. The first frame after a rest, a new size,
        // place or look, and a change over most of the surface go whole.
        let mut list = Pass::list();
        unsafe { self.paint(g, pal, &rt, &brush, &f, &mut list) };
        let marks = list.marks.unwrap_or_default();
        let (w, h) = (self.surf.w, self.surf.h);
        let full = RECT { left: 0, top: 0, right: w, bottom: h };
        let clear = self.shot_bg.unwrap_or(col(0.0, 0.0, 0.0, 0.0));
        let look = Fp::new(0).u(w as u32).u(h as u32).u(self.geo.ov_x as u32).u(self.geo.ov_y as u32).w(pal.look_key()).col(&pal.orange).col(&pal.dot).col(&pal.separator).col(&clear).done();
        let running = self.shown_at.is_some_and(|t| f.now.saturating_duration_since(t).as_secs_f32() < 0.25);
        let damage = match &self.shown {
            Some((k, old)) if *k == look && running => changed(old, &marks)
                .map(|r| RECT { left: r.left.max(0), top: r.top.max(0), right: r.right.min(w), bottom: r.bottom.min(h) })
                .filter(|r| r.right > r.left && r.bottom > r.top)
                .map(|r| if (r.right - r.left) as i64 * (r.bottom - r.top) as i64 * 10 > w as i64 * h as i64 * 6 { full } else { r }),
            _ => Some(full),
        };
        self.shown = Some((look, marks));
        self.shown_at = Some(f.now);
        #[cfg(aroot_dev)]
        {
            let a = damage.map_or(0, |d| (d.right - d.left) as u64 * (d.bottom - d.top) as u64);
            self.sent = (self.sent.0 + 1, self.sent.1 + a, self.sent.2 + damage.is_some_and(|d| d == full) as u64);
        }
        if let Some(d) = damage {
            let part = (d != full).then_some(d);
            // Only that rect is copied between the DIB and Direct2D.
            self.surf.bind(part);
            unsafe {
                rt.BeginDraw();
                if let Some(c) = part {
                    rt.PushAxisAlignedClip(&rf(c.left as f32, c.top as f32, c.right as f32, c.bottom as f32), D2D1_ANTIALIAS_MODE_ALIASED);
                }
                // (Inside a clip, only the clip is cleared.)
                rt.Clear(Some(&clear));
                self.paint(g, pal, &rt, &brush, &f, &mut Pass::draw(part));
                if part.is_some() {
                    rt.PopAxisAlignedClip();
                }
                if rt.EndDraw(None, None).is_err() {
                    // The surface may hold anything now: all of it next time.
                    self.shown = None;
                }
            }
        }
        let geo = self.geo;
        let (bg_left, total, bt) = (f.bg_left, f.total, f.bt);
        // Blur window: exactly the same rounded rect as the glass (whole-pixel coordinates),
        // cut at the screen edge while it slides away so it never reaches a monitor below.
        let vis_h = (geo.ov_h as f32 - bt).min(geo.bg_h).floor() as i32;
        if vis_h >= 1 {
            if self.bg_clipped {
                self.bg_clipped = false;
                self.host.set_opacity(1.0);
            }
            // The shape stays the whole plate: cut at the edge, its lower corners are below it.
            self.host.place_cut(geo.ov_x + bg_left as i32, geo.ov_y + bt as i32, total as i32, vis_h, geo.radius, false, geo.bg_h.floor() as i32);
        } else if !self.bg_clipped {
            self.bg_clipped = true;
            self.host.set_opacity(0.0);
            self.host.place(geo.ov_x + bg_left as i32, geo.ov_y + geo.ov_h - 1, total as i32, 1, 0.0, false);
        }
        match damage {
            Some(d) if d != full && self.surf.present_rect(self.fg, geo.ov_x, geo.ov_y, 255, d) => {}
            Some(_) => self.surf.present(self.fg, geo.ov_x, geo.ov_y, 255),
            None => {}
        }
    }

    /// Everything the dock shows, in drawing order. `p` either lists the elements (their bounds
    /// and what they are drawn from) or draws the ones in the area being redrawn; both walks
    /// see the same `Frame`, so they agree.
    unsafe fn paint(&mut self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Frame, p: &mut Pass) {
        let geo = self.geo;
        let s = geo.s;
        let (bb, bt, bg_left, total, lefts, dragged, removing) = (f.bb, f.bt, f.bg_left, f.total, &f.lefts, f.dragged, f.removing);
        let trigger = col(0.0, 0.0, 0.0, 1.0 / 255.0);
        if self.wants_hidden() {
            // Invisible trigger (alpha 1/255 = receives the mouse, looks empty): the
            // bottom-edge strip and the pill with a small margin around it.
            let z = self.hot_zone();
            if p.want(z, Fp::new(1).rect(&z).done()) {
                brush.SetColor(&trigger);
                rt.FillRectangle(&z, brush);
            }
            let z = self.pill_hit_rect();
            if !self.no_pill && p.want(z, Fp::new(2).rect(&z).done()) {
                brush.SetColor(&trigger);
                rt.FillRectangle(&z, brush);
            }
        }
        // Home-indicator pill: grows in from the center as the dock leaves.
        let pv = if self.no_pill { 0.0 } else { smoothstep(0.45, 1.0, f.hv) };
        if pv > 0.01 {
            let pr = self.pill_rect();
            let cx = (pr.left + pr.right) / 2.0;
            let w = (pr.right - pr.left) * (0.35 + 0.65 * pv);
            let r = rf(cx - w / 2.0, pr.top, cx + w / 2.0, pr.bottom);
            let rad = (pr.bottom - pr.top) / 2.0;
            let a = if self.hot { 1.0 } else { 0.82 } * pv;
            // An app asking for attention tints the pill (the dock doesn't bounce while hidden).
            let core = if f.attention { with_a(pal.orange, 0.95 * a) } else { col(1.0, 1.0, 1.0, 0.92 * a) };
            let halo = rf(r.left - s, r.top - s, r.right + s, r.bottom + s);
            if p.want(halo, Fp::new(3).rect(&r).f(rad).f(a).col(&core).done()) {
                // Dark halo keeps it readable on white windows, white core on dark ones.
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.22 * a));
                rt.FillRoundedRectangle(&rr(halo.left, halo.top, halo.right, halo.bottom, rad + s), brush);
                brush.SetColor(&core);
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
            }
        }

        // Hover zone (alpha 1/255) so the mouse stays on the dock while icons grow.
        if self.mouse.is_some() && !self.wants_hidden() {
            let top = bb - geo.pad_bottom - geo.base * f.maxs - 6.0 * s;
            let z = rf(bg_left, top, bg_left + total, geo.ov_h as f32);
            if p.want(z, Fp::new(4).rect(&z).done()) {
                brush.SetColor(&trigger);
                rt.FillRectangle(&z, brush);
            }
        }

        // Liquid edge under the glass tint and rim (same rect as the blur window).
        // Clipped to the glass outline (continuous corners), like the blur and the rim.
        // (Its band and fade live in `Lens`: redrawn on every frame while it shows.)
        if self.lens.visible() && p.want(rf(bg_left - 2.0, bt - 2.0, bg_left + total + 2.0, bb + 2.0), 0) {
            // The outline is made again only when the glass moved or changed size.
            let ck = [bg_left.to_bits(), bt.to_bits(), total.to_bits(), bb.to_bits(), geo.radius.to_bits()];
            if self.lens_clip.as_ref().map(|c| c.0) != Some(ck) {
                let outline = crate::ui::gfx::glass_outline(bg_left, bt, bg_left + total, bb, geo.radius);
                self.lens_clip = rt.GetFactory().ok().and_then(|f| crate::ui::gfx::path_from_points(&f, &[outline])).and_then(|p| p.cast::<ID2D1Geometry>().ok()).map(|g| (ck, g));
            }
            match self.lens_clip.as_ref().map(|c| c.1.clone()) {
                Some(c) => {
                    let params = D2D1_LAYER_PARAMETERS {
                        // Only the glass rect: the software renderer sizes the layer by
                        // these bounds (unbounded = the whole dock surface each frame).
                        contentBounds: rf(bg_left - 1.0, bt - 1.0, bg_left + total + 1.0, bb + 1.0),
                        geometricMask: std::mem::ManuallyDrop::new(Some(c)),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: windows_numerics::Matrix3x2::identity(),
                        opacity: 1.0,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS_NONE,
                    };
                    rt.PushLayer(&params, None);
                    self.lens.draw(rt, bg_left, bt, total, geo.ov_x);
                    rt.PopLayer();
                    let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
                }
                None => self.lens.draw(rt, bg_left, bt, total, geo.ov_x),
            }
        }
        if let Some((_, pad, _, k)) = &self.bg_cache {
            let plate = rf(bg_left - pad, bt - pad, bg_left + total + pad, bb + pad);
            if p.want(plate, Fp::new(5).f(bg_left).f(bt).f(total).f(bb).w(k.0).u(k.1).done()) {
                self.draw_bg(rt, bg_left, bt, bg_left + total, bb);
            }
        }

        if let Some(sx) = f.sep {
            // macOS 27: ≈ 0.72 of the plate tall, a clearly drawn 1 pt line (First Look 0:07.8).
            let c = if pal.hc {
                pal.separator
            } else if pal.dark {
                col(1.0, 1.0, 1.0, 0.22)
            } else {
                col(0.0, 0.0, 0.0, 0.20)
            };
            let h = geo.bg_h * 0.72;
            let (y0, y1, lw) = (bt + (geo.bg_h - h) / 2.0, bt + (geo.bg_h + h) / 2.0, s.max(1.0));
            if p.want(rf(sx - lw, y0, sx + lw, y1), Fp::new(6).f(sx).f(y0).f(y1).f(lw).col(&c).done()) {
                brush.SetColor(&c);
                rt.DrawLine(pt(sx, y0), pt(sx, y1), brush, lw, None);
            }
        }

        let mut order: Vec<usize> = (0..self.items.len()).filter(|&i| Some(i) != dragged).collect();
        if let Some(d) = dragged {
            // The dragged icon is drawn last, on top of its neighbours.
            order.push(d);
        }
        for i in order {
            let it = &self.items[i];
            let size = geo.base * it.scale * it.appear;
            if size < 1.0 {
                continue;
            }
            let mut lift = it.yoff;
            if let Some((start, _, _)) = it.bounce {
                // macOS-style parabolic bounce (fast rise, falls with gravity).
                let p = ((f.now - start).as_secs_f32() % BOUNCE_PERIOD) / BOUNCE_PERIOD;
                lift += geo.base * 0.55 * 4.0 * p * (1.0 - p);
            }
            let mut x = lefts[i] + it.xoff;
            let mut op = 1.0;
            if Some(i) == dragged {
                if let Some(p) = &self.press {
                    x = p.x - p.grab;
                    lift = self.drag_lift(size, bb);
                }
                if removing {
                    op = 0.55;
                }
            }
            // Keep it inside the overlay (the surface ends there).
            lift = lift.min((bb - geo.pad_bottom - size - 2.0).max(0.0));
            let bottom = bb - geo.pad_bottom - lift;
            let dest = rf(x, bottom - size, x + size, bottom);
            let pressed = self.press.as_ref().map(|p| !p.dragging && p.key == it.key).unwrap_or(false) && f.hovered == Some(i);
            let opacity = if pressed { 0.62 } else { 1.0 } * it.appear.min(1.0) * op;
            let bmp = if size > geo.base + 0.5 { it.tile_big.as_ref().or(it.tile_small.as_ref()) } else { it.tile_small.as_ref().or(it.tile_big.as_ref()) };
            let fade = it.icon_fade.map(|t0| ease_out((f.now - t0).as_secs_f32() / ICON_FADE)).unwrap_or(1.0);
            let (hl, ring) = (self.drop_hl == Some(i), self.kbd == Some(i));
            // The tile's baked shadow, the focus ring around it.
            let m = (size * TILE_MARGIN).max(if ring { 5.5 * s + 1.0 } else { 0.0 });
            let flags = hl as u32 | (ring as u32) << 1 | ((Some(i) == dragged) as u32) << 2 | (it.icon_failed.is_some() as u32) << 3;
            let key = Fp::new(7).s(&it.key).s(&it.name).rect(&dest).f(opacity).f(fade).w(bmp.map_or(0, |b| b.as_raw() as u64)).u(flags).done();
            if p.want(rf(dest.left - m, dest.top - m, dest.right + m, dest.bottom + m), key) {
                match bmp {
                    Some(b) => {
                        if fade < 1.0 {
                            self.draw_placeholder(g, rt, brush, pal, it, dest, size, opacity * (1.0 - fade));
                        }
                        let m = size * TILE_MARGIN;
                        let d = rf(dest.left - m, dest.top - m, dest.right + m, dest.bottom + m);
                        rt.DrawBitmap(b, Some(&d), opacity * fade, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                    }
                    None => self.draw_placeholder(g, rt, brush, pal, it, dest, size, opacity),
                }
                if hl {
                    // Drop target: the icon darkens under the dragged files.
                    brush.SetColor(&col(0.0, 0.0, 0.0, 0.32));
                    rt.FillRoundedRectangle(&rr(dest.left, dest.top, dest.right, dest.bottom, size * 0.24), brush);
                }
                if ring {
                    // Keyboard focus ring (HIG: visible focus for full keyboard access).
                    // Further out and bolder than a control's ring: it circles a big icon.
                    crate::ui::widgets::focus::focus_ring_with(rt, brush, &dest, size * 0.25, pal, 3.0 * s, 2.5 * s, pal.accent.a);
                }
            }
            if let Some(z) = dockmark::bounds(&dest, ICON_INSET, &it.mark) {
                let a = it.appear.min(1.0) * op;
                let mut k = Fp::new(11).rect(&dest).f(a).w(pal.look_key());
                k = match &it.mark.badge {
                    Some(dockmark::Badge::Count(t)) => k.s(t),
                    Some(dockmark::Badge::Image(p)) => k.w(std::sync::Arc::as_ptr(p) as u64),
                    None => k,
                };
                if let Some(p) = it.mark.progress {
                    k = k.f(p.part).u(p.state as u32);
                }
                if p.want(z, k.done()) {
                    dockmark::draw(g, pal, rt, brush, &dest, ICON_INSET, &it.mark, a);
                }
            }
            if !it.windows.is_empty() && !it.leaving && Some(i) != dragged {
                // Running dot (orange while the app asks for attention).
                // Attention: orange *and* a larger dot (HIG: never colour alone).
                let c = if it.attention { with_a(pal.orange, 0.95) } else { pal.dot };
                let c = with_a(c, c.a * it.appear);
                let r = (1.9 * s).max(1.5) * if it.attention { 1.35 } else { 1.0 };
                let dy = (geo.pad_bottom + geo.base * ICON_INSET) * 0.5;
                let (cx, cy) = (lefts[i] + it.xoff + size / 2.0, bb - dy);
                if p.want(rf(cx - r, cy - r, cx + r, cy + r), Fp::new(8).f(cx).f(cy).f(r).col(&c).done()) {
                    brush.SetColor(&c);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r }, brush);
                }
            }
        }

        if let Some(k) = self.drop_gap.filter(|&k| k < lefts.len()) {
            // Pin slot for apps / folders dragged onto the dock: an accent bar between icons.
            let x = lefts[k] - geo.spacing / 2.0;
            let (h, w) = (geo.base * 0.8, (3.0 * s).max(2.0));
            let bottom = bb - geo.pad_bottom - geo.base * 0.1;
            let z = rf(x - w / 2.0, bottom - h, x + w / 2.0, bottom);
            if p.want(z, Fp::new(9).rect(&z).done()) {
                brush.SetColor(&pal.accent);
                rt.FillRoundedRectangle(&rr(z.left, z.top, z.right, z.bottom, w / 2.0), brush);
            }
        }

        // Glass capsule label (cached bitmap) above the hovered icon ("Remove" while dragging off).
        let label_at = if removing { dragged } else { f.show_label };
        if let (Some(i), Some(text), Some((name, pk, bmp, lw, lh))) = (label_at, &f.label_text, self.label_cache.first()) {
            if name == text {
                let size = geo.base * self.items[i].scale;
                let (cx, lift) = match (&self.press, removing) {
                    (Some(p), true) => (p.x - p.grab + size / 2.0, self.drag_lift(size, bb)),
                    _ => (lefts[i] + size / 2.0, 0.0),
                };
                let l = clampf(cx - lw / 2.0, 0.0, geo.ov_w as f32 - lw).round();
                let t = label_top(&geo, bb - geo.pad_bottom - size - lift, *lh);
                let z = rf(l, t, l + lw, t + lh);
                if p.want(z, Fp::new(10).s(name).w(*pk).rect(&z).done()) {
                    rt.DrawBitmap(bmp, Some(&z), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                }
            }
        }
    }
}

/// The slot of an icon dragged to `center` among its neighbours' drawn centres.
fn slot_at(centers: impl Iterator<Item = f32>, center: f32) -> usize {
    centers.filter(|&c| c < center).count()
}

/// One frame's state, worked out once for both walks over its elements (`Dock::paint`).
struct Frame {
    hovered: Option<usize>,
    removing: bool,
    dragged: Option<usize>,
    show_label: Option<usize>,
    label_text: Option<String>,
    lefts: Vec<f32>,
    bg_left: f32,
    total: f32,
    sep: Option<f32>,
    /// Bottom and top of the glass plate.
    bb: f32,
    bt: f32,
    /// The largest icon scale.
    maxs: f32,
    now: Instant,
    /// Slide-away value (`hide_value`).
    hv: f32,
    attention: bool,
}

/// One element of a frame: its bounds (surface px, with a pixel for antialiasing) and a
/// fingerprint of what it is drawn from (0: different on every frame).
type Mark = (RECT, u64);

/// One walk over a frame's elements: list them (`marks`), or draw the ones that touch `clip`
/// (None: all of them).
struct Pass {
    marks: Option<Vec<Mark>>,
    clip: Option<RECT>,
}

impl Pass {
    fn list() -> Pass {
        Pass { marks: Some(Vec::new()), clip: None }
    }

    fn draw(clip: Option<RECT>) -> Pass {
        Pass { marks: None, clip }
    }

    /// An element covering `r` (overlay px) with fingerprint `key`. true = draw it now.
    fn want(&mut self, r: D2D_RECT_F, key: u64) -> bool {
        let b = RECT { left: r.left.floor() as i32 - 1, top: r.top.floor() as i32 - 1, right: r.right.ceil() as i32 + 1, bottom: r.bottom.ceil() as i32 + 1 };
        match &mut self.marks {
            Some(m) => {
                m.push((b, key));
                false
            }
            None => self.clip.is_none_or(|c| b.left < c.right && c.left < b.right && b.top < c.bottom && c.top < b.bottom),
        }
    }
}

/// Bounding box of the elements one frame has and the other hasn't (None: they look the same).
fn changed(old: &[Mark], new: &[Mark]) -> Option<RECT> {
    let mut d: Option<RECT> = None;
    for (a, b) in [(old, new), (new, old)] {
        for e in a.iter().filter(|e| e.1 == 0 || !b.contains(e)) {
            let r = e.0;
            d = Some(match d {
                Some(u) => RECT { left: u.left.min(r.left), top: u.top.min(r.top), right: u.right.max(r.right), bottom: u.bottom.max(r.bottom) },
                None => r,
            });
        }
    }
    d
}

/// Fingerprint of an element (FNV-1a over the values it is drawn with).
#[derive(Clone, Copy)]
struct Fp(u64);

impl Fp {
    fn new(kind: u32) -> Fp {
        Fp(0xcbf2_9ce4_8422_2325).u(kind)
    }

    fn u(self, v: u32) -> Fp {
        let mut h = self.0;
        for b in v.to_le_bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        Fp(h)
    }

    fn f(self, v: f32) -> Fp {
        self.u(v.to_bits())
    }

    fn w(self, v: u64) -> Fp {
        self.u(v as u32).u((v >> 32) as u32)
    }

    fn s(self, t: &str) -> Fp {
        let mut h = self.0;
        for b in t.bytes() {
            h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
        }
        Fp(h).u(t.len() as u32)
    }

    fn rect(self, r: &D2D_RECT_F) -> Fp {
        self.f(r.left).f(r.top).f(r.right).f(r.bottom)
    }

    fn col(self, c: &D2D1_COLOR_F) -> Fp {
        self.f(c.r).f(c.g).f(c.b).f(c.a)
    }

    /// Never 0 (that means "always changed").
    fn done(self) -> u64 {
        self.0 | 1
    }
}

/// The plate's own light (baked once, see `Dock::ensure_bg`), as measured on macOS 27 (First
/// Look 0:07.8): the specular edge runs along the whole top and bottom (about +35–40 luma over
/// the face, both edges alike) and fades out on the short ends, i.e. it follows the vertical
/// part of the edge's normal, not the diagonal light of menus; a soft glow just inside it; and
/// a two-part depth shadow (a tight contact shadow and a wide soft one). No specular edge on an
/// opaque plate (Reduce Transparency), nothing but the plain plate in a contrast theme.
unsafe fn plate_light(g: &Gfx, rt: &ID2D1RenderTarget, rect: D2D_RECT_F, radius: f32, s: f32, pal: &Palette) {
    if pal.hc {
        return;
    }
    let Ok(brush) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None) else { return };
    if let Some(out) = g.outside(rect, radius, 60.0 * s) {
        let k = pal.glass_shadow;
        let room = 26.0 * s;
        with_clip(rt, &out, || {
            glass_shadow(rt, &brush, rect, radius, k * 0.45, 2.0 * s, 1.0 * s, room);
            glass_shadow(rt, &brush, rect, radius, k * 0.55, 8.0 * s, 3.0 * s, room);
        });
    }
    if pal.opaque.is_some() {
        return;
    }
    let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
    let ext = glass_corner(radius, w, h).max(1.0);
    let u = (ext / h).min(0.5);
    let (top, bottom) = if pal.dark { (0.46, 0.36) } else { (0.72, 0.60) };
    // Edge light ~ |n.y|: full along the long edges, a faint floor on the round ends.
    let side = 0.10;
    let edge = |k: f32| {
        [
            (0.0, col(1.0, 1.0, 1.0, top * k)),
            (u, col(1.0, 1.0, 1.0, top * side * k)),
            (1.0 - u, col(1.0, 1.0, 1.0, bottom * side * k)),
            (1.0, col(1.0, 1.0, 1.0, bottom * k)),
        ]
    };
    let bw = (1.1 * s).max(1.0);
    for (a, b, k) in [(0.0, -bw, 1.0), (-bw, -3.5 * s, 0.16)] {
        if let (Some(ring), Some(grad)) = (g.glass_ring(rect, radius, a, b), linear(rt, pt(0.0, rect.top), pt(0.0, rect.bottom), &edge(k))) {
            rt.FillGeometry(&ring, &grad, None);
        }
    }
}

/// The name label's size from the icon size (see `Geo::label_h`); 20 DIP at least for its
/// 13 DIP text.
fn set_label_geo(geo: &mut Geo) {
    let s = geo.s;
    geo.label_h = (geo.base * 0.40).max(20.0 * s).round();
    geo.label_tail = (geo.base * geo.mag * 0.07).max(4.0 * s).round();
    geo.label_gap = (geo.base * 0.19).round();
}

/// `--bar-render`: Dock name labels over sample icons (magnified and not) as PNGs, light and
/// dark, at 2x. No window.
#[cfg(aroot_dev)]
pub fn render_label_png(g: &Gfx, dir: &std::path::Path) {
    let s = 2.0;
    for dark in [false, true] {
        let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        let Ok(fmt) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL) else { return };
        let _ = unsafe { fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER) };
        let (w, h) = (900, 300);
        let Ok(surf) = Surface::new(g, w, h) else { return };
        let rt: ID2D1RenderTarget = (*surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&if dark { col(0.16, 0.20, 0.30, 1.0) } else { col(0.62, 0.74, 0.86, 1.0) }));
            let Ok(brush) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0), None) else { return };
            // Left: magnification 1.75 (the default), right: off.
            for (k, (mag, name)) in [(1.75f32, "Safari"), (1.0, "System Settings")].into_iter().enumerate() {
                let mut geo = Geo { s, base: 48.0 * s, mag, ov_w: w, ..Default::default() };
                set_label_geo(&mut geo);
                let size = geo.base * mag;
                let cx = 220.0 + k as f32 * 460.0;
                let icon_top = h as f32 - 20.0 - size;
                brush.SetColor(&col(0.20, 0.55, 0.95, 1.0));
                rt.FillRoundedRectangle(&rr(cx - size / 2.0, icon_top, cx + size / 2.0, icon_top + size, size * 0.22), &brush);
                if let Some((b, lw, lh)) = bake_label(g, &rt, &pal, &fmt, name, &geo) {
                    let l = (cx - lw / 2.0).round();
                    let t = label_top(&geo, icon_top, lh);
                    rt.DrawBitmap(&b, Some(&rf(l, t, l + lw, t + lh)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                }
            }
            let _ = rt.EndDraw(None, None);
        }
        let _ = surf.save_png(&dir.join(format!("dock-label-{}.png", if dark { "dark" } else { "light" })));
    }
}

/// Room around a baked label for its shadow (px).
fn label_pad(s: f32) -> f32 {
    (14.0 * s).ceil()
}

/// Top of a baked label (`bake_label`, `lh` tall) whose tail points at an icon with its top at
/// `icon_top`; never above the overlay (the capsule's top then rests at its edge).
pub fn label_top(geo: &Geo, icon_top: f32, lh: f32) -> f32 {
    let pad = label_pad(geo.s);
    let bottom = icon_top - geo.label_gap + pad;
    (bottom - lh).max(-pad).round()
}

/// The Dock's name label: a glass capsule with a small tail under its middle pointing at the
/// icon (macOS 27), baked once per name. Returns the bitmap and its size (shadow room
/// included; the tail's tip is `label_pad` above the bottom).
pub fn bake_label(g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, fmt: &IDWriteTextFormat, name: &str, geo: &Geo) -> Option<(ID2D1Bitmap, f32, f32)> {
    let s = geo.s;
    let pad = label_pad(s);
    // A very long name (a pinned document) ends in "…" instead of running off the overlay.
    let shown = fit_text(g, fmt, name, geo.ov_w as f32 - 24.0 * s - pad * 2.0);
    let tw = g.measure(fmt, &shown);
    let bh = geo.label_h;
    let bw = (tw + bh * 0.9).max(bh * 1.6).ceil();
    let tail = geo.label_tail;
    let (lw, lh) = (bw + pad * 2.0, bh + tail + pad * 2.0);
    unsafe {
        let brt = rt.CreateCompatibleRenderTarget(Some(&D2D_SIZE_F { width: lw, height: lh }), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok()?;
        brt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        brt.BeginDraw();
        brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
        let r = rf(pad, pad, pad + bw, pad + bh);
        // One translucent surface: capsule and tail are drawn opaque inside a layer that has the
        // glass's opacity, so where they meet nothing doubles up and no rim crosses the joint.
        let face = pal.opaque.unwrap_or(D2D1_COLOR_F { a: 1.0, ..pal.menu_glass });
        let alpha = if pal.opaque.is_some() { 1.0 } else { pal.menu_glass.a };
        let cx = (r.left + r.right) / 2.0;
        let tail_w = tail * 2.6;
        // The tail: filled from just inside the capsule (`closed`), its two sides alone for the
        // contour (`sides`).
        let (top, tip) = (r.bottom - 1.5 * s, r.bottom + tail);
        let k = (tail_w / 2.0) * 0.22;
        let slope = tail / (tail_w / 2.0);
        let tail_geo = |closed: bool| -> Option<ID2D1PathGeometry> {
            let path = g.d2d.CreatePathGeometry().ok()?;
            let sink = path.Open().ok()?;
            if closed {
                sink.BeginFigure(pt(cx - tail_w / 2.0, top), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(pt(cx - tail_w / 2.0, r.bottom));
            } else {
                sink.BeginFigure(pt(cx - tail_w / 2.0, r.bottom), D2D1_FIGURE_BEGIN_HOLLOW);
            }
            sink.AddLine(pt(cx - k, tip - k * slope));
            // A softly rounded tip.
            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: pt(cx, tip + 0.3 * s), point2: pt(cx + k, tip - k * slope) });
            sink.AddLine(pt(cx + tail_w / 2.0, r.bottom));
            if closed {
                sink.AddLine(pt(cx + tail_w / 2.0, top));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            } else {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close().ok()?;
            Some(path)
        };
        let (tail_path, tail_sides) = (tail_geo(true), tail_geo(false));
        // The capsule's drop shadow, as `Glass::Solo` draws it: outside the capsule and the tail
        // only (the face is translucent, a shadow under it would darken it).
        if !pal.hc {
            let out = g.outside(r, bh / 2.0, 60.0 * s).and_then(|o| {
                let Some(tp) = &tail_path else { return Some(o) };
                let path = g.d2d.CreatePathGeometry().ok()?;
                let sink = path.Open().ok()?;
                o.CombineWithGeometry(tp, D2D1_COMBINE_MODE_EXCLUDE, None, 0.1, &sink).ok()?;
                sink.Close().ok()?;
                path.cast::<ID2D1Geometry>().ok()
            });
            if let (Ok(b), Some(out)) = (brt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 0.0), None), out) {
                let small = ((140.0 * s - bw.min(bh)) / (100.0 * s)).clamp(0.0, 1.0);
                with_clip(&brt, &out, || glass_shadow(&brt, &b, r, bh / 2.0, pal.glass_shadow * (1.0 + 0.35 * small), 3.5 * s, 2.0 * s, 14.0 * s));
            }
        }
        let layer = D2D1_LAYER_PARAMETERS {
            contentBounds: rf(0.0, 0.0, lw, lh),
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: windows_numerics::Matrix3x2::identity(),
            opacity: alpha,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        brt.PushLayer(&layer, None);
        // (A throw-away target: not through the chrome cache, see `ensure_bg`.)
        draw_glass_uncached(Glass::Solo, g, &brt, r, bh / 2.0, s, pal, face, false);
        if let (Some(tp), Ok(b)) = (&tail_path, brt.CreateSolidColorBrush(&face, None)) {
            // Its sides get the glass's edge: the faint dark contour, or the hairline / contrast
            // border of an opaque surface (half of the stroke shows, outside).
            let edge = if pal.opaque.is_some() {
                Some((if pal.hc { pal.text } else { pal.hairline }, if pal.hc { 2.0 * s.max(1.0) } else { 2.0 }))
            } else {
                (pal.contour > 0.0).then_some((col(0.0, 0.0, 0.0, pal.contour), 1.5 * s))
            };
            if let (Some((c, w)), Some(sides)) = (edge, &tail_sides) {
                b.SetColor(&c);
                brt.DrawGeometry(sides, &b, w, &g.round);
            }
            b.SetColor(&face);
            brt.FillGeometry(tp, &b, None);
        }
        brt.PopLayer();
        if let Ok(brush) = brt.CreateSolidColorBrush(&pal.text, None) {
            let text: Vec<u16> = shown.encode_utf16().collect();
            brt.DrawText(&text, fmt, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        brt.EndDraw(None, None).ok()?;
        let b = brt.GetBitmap().ok()?;
        Some((b, lw, lh))
    }
}

/// The part of the palette a baked icon tile shows (its shadow strength): a light / dark or
/// accent change keeps the tiles (and never reloads icons from disk).
fn tile_look(pal: &Palette) -> u64 {
    apptile::Look::new(pal).key()
}

/// Load signature: what was asked of the icon loader.
/// (`light`: the tile, for icons that have a picture of their own for it.)
fn load_sig(src: &str, sizes: &[i32], light: bool) -> String {
    let s: Vec<String> = sizes.iter().map(|v| v.to_string()).collect();
    format!("{src}|{}{}", s.join("x"), if light && icons::by_tile(src) { "l" } else { "" })
}

fn hsv(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let i = (h * 6.0).floor();
    let f = h * 6.0 - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - f * s), v * (1.0 - (1.0 - f) * s));
    match i as i32 % 6 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    }
}

#[cfg(aroot_dev)]
/// `aroot --dock-bench`: what one frame costs (tick + software render + the push to a layered
/// window), measured off-screen with a dock of real app icons: the pointer sweeping over the
/// icons like a hand moving along the dock, then one icon bouncing at rest. The layered window
/// is never shown.
pub fn bench() -> String {
    let mut log = String::new();
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return format!("Direct2D failed: {e}\n"),
    };
    let pal = Palette::new(true, 0.26, crate::config::Accent::Blue);
    // Hidden (no WS_VISIBLE, never shown): the frames still go to the compositor's copy.
    let win = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            windows::core::w!("STATIC"),
            windows::core::w!("aroot dock bench"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap_or_default();
    let Ok(mut d) = Dock::new(&g, GlassHost::new(None, HWND::default(), true), win) else { return "dock failed\n".into() };
    let sys = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let exes = ["notepad.exe", "explorer.exe", "regedit.exe", "System32\\calc.exe", "System32\\cmd.exe", "System32\\taskmgr.exe", "System32\\mspaint.exe", "System32\\charmap.exe", "System32\\mmc.exe", "System32\\control.exe", "System32\\msinfo32.exe", "System32\\magnify.exe", "System32\\osk.exe", "System32\\snippingtool.exe"];
    for (i, e) in exes.iter().enumerate() {
        let p = format!("{sys}\\{e}");
        d.items.push(Item::new(Kind::Pinned, format!("k{i}"), e.to_string(), Launch::Path(p.clone()), p));
    }
    let mon = unsafe {
        let m = windows::Win32::Graphics::Gdi::MonitorFromPoint(POINT { x: 0, y: 0 }, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY);
        let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO { cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32, ..Default::default() };
        let _ = windows::Win32::Graphics::Gdi::GetMonitorInfoW(m, &mut mi);
        mi.rcMonitor
    };
    let s = std::env::var("AROOT_BENCH_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.6f32);
    d.configure(&g, mon, s, 48.0, 1.75);
    // Icons load on background threads: wait for them (the tiles are baked on render).
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f32() < 4.0 {
        d.render(&g, &pal);
        if d.items.iter().all(|it| it.tile_small.is_some() || it.icon_failed.is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let baked = d.items.iter().filter(|it| it.tile_small.is_some()).count();
    log.push_str(&format!("icons baked {baked}/{} ({:.0} ms), overlay {}x{} px, s {s}, window {}\n", d.items.len(), t0.elapsed().as_secs_f32() * 1000.0, d.geo.ov_w, d.geo.ov_h, !win.is_invalid()));
    let scales: Vec<f32> = d.items.iter().map(|i| i.scale).collect();
    let (_, bg_left, total, _) = d.layout(&scales);
    let y = d.geo.ov_h as f32 - d.geo.pad_bottom - d.geo.base * 0.5;
    // Like the app while frames run (AROOT_BENCH_QOS=0: the default scheduling).
    let qos = std::env::var("AROOT_BENCH_QOS").map(|v| v != "0").unwrap_or(true);
    crate::ui::motion::high_qos(qos);
    log.push_str(&format!("high qos: {qos}\n"));
    // (name, frames, pointer x at frame f: None = away from the dock)
    type Path = fn(f32, f32, usize) -> Option<f32>;
    let runs: [(&str, usize, Path); 2] = [
        // Back and forth across the dock, ~1.5 s per pass at 165 frames/s.
        ("sweep", 480, |l, w, f| Some(l + w * (0.5 - 0.5 * (f as f32 / 240.0 * std::f32::consts::PI).cos()))),
        // One icon hopping (an app launching), the pointer elsewhere.
        ("bounce", 240, |_, _, _| None),
    ];
    for (name, frames, path) in runs {
        if path(bg_left, total, 0).is_none() {
            // Settle first (icons back to rest), then start the hops.
            d.on_leave();
            d.reset_clock();
            for _ in 0..90 {
                d.tick();
                d.render(&g, &pal);
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
            d.start_bounce(3, false);
        }
        d.sent = (0, 0, 0);
        let (mut tick, mut render, mut worst) = (0.0f64, 0.0f64, 0.0f64);
        d.reset_clock();
        for f in 0..frames {
            if let Some(x) = path(bg_left, total, f) {
                d.on_move(x, y);
            }
            let a = Instant::now();
            d.tick();
            let b = Instant::now();
            d.render(&g, &pal);
            let c = Instant::now();
            tick += (b - a).as_secs_f64();
            render += (c - b).as_secs_f64();
            worst = worst.max((c - a).as_secs_f64());
            if (c - a).as_secs_f64() > 0.005 {
                log.push_str(&format!("  slow {name} frame {f}: {:.2} ms (max scale {:.2})\n", (c - a).as_secs_f64() * 1000.0, d.items.iter().map(|i| i.scale).fold(0.0f32, f32::max)));
            }
            std::thread::sleep(std::time::Duration::from_micros(6000));
        }
        log.push_str(&format!(
            "{name}: tick {:.3} ms, render+present {:.3} ms, worst {:.3} ms ({frames} frames)\n",
            tick * 1000.0 / frames as f64,
            render * 1000.0 / frames as f64,
            worst * 1000.0
        ));
        let (n, px, whole) = d.sent;
        let area = (d.surf.w as u64 * d.surf.h as u64).max(1);
        log.push_str(&format!("  sent {:.1}% of the surface per frame, {whole} of {n} frames whole\n", px as f64 * 100.0 / (n.max(1) * area) as f64));
    }
    unsafe {
        let _ = DestroyWindow(win);
    }
    log
}

/// `--dock-render`: every kind of badge and progress bar.
#[cfg(aroot_dev)]
fn sample_marks(items: &mut [Item]) {
    use dockmark::{Badge, Mark, Progress, State};
    let mut data = vec![0u8; 48 * 48 * 4];
    for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % 48) as f32 - 23.5, (i / 48) as f32 - 23.5);
        if x.hypot(y) < 23.0 {
            *p = [80, 190, 60, 255];
        }
    }
    let status = std::sync::Arc::new(Pixels { w: 48, h: 48, data, bbox: (0, 0, 48, 48), full: false });
    let count = |t: &str| Some(Badge::Count(t.into()));
    let bar = |part, state| Some(Progress { part, state });
    let marks = [
        (count("3"), None),
        (count("12"), None),
        (count("99+"), bar(0.4, State::Normal)),
        (None, bar(0.7, State::Normal)),
        (None, bar(0.0, State::Busy)),
        (None, bar(0.5, State::Paused)),
        (None, bar(0.2, State::Error)),
        (Some(Badge::Image(status)), None),
    ];
    for (it, (badge, progress)) in items.iter_mut().skip(1).zip(marks) {
        it.mark = Mark { badge, progress };
    }
}

#[cfg(aroot_dev)]
/// `aroot --dock-render <dir> [--size N] [--tint T] [--scale S]`: the Dock with real app icons over a dark
/// and a light wallpaper sample, in light and dark mode, at rest and magnified, plus every icon
/// style on the dark sample. The glass face (DWM in the app) is simulated over the flat colour.
/// No window is shown, no running instance is touched.
pub fn render_png(dir: &std::path::Path, size: f32, tint: f32, scale: f32) -> String {
    use crate::config::WidgetStyle;
    let _ = std::fs::create_dir_all(dir);
    let mut log = String::new();
    let Ok(g) = Gfx::new() else { return "Direct2D failed\n".into() };
    let sys = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_else(|_| "C:\\Program Files (x86)".into());
    let apps: Vec<(String, String)> = vec![
        ("Finder".into(), format!("{sys}\\explorer.exe")),
        ("Edge".into(), format!("{pf86}\\Microsoft\\Edge\\Application\\msedge.exe")),
        ("Terminal".into(), "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into()),
        ("Settings".into(), "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel".into()),
        ("Notepad".into(), format!("{sys}\\notepad.exe")),
        ("Calculator".into(), format!("{sys}\\System32\\calc.exe")),
        ("Paint".into(), format!("{sys}\\System32\\mspaint.exe")),
        ("Command Prompt".into(), format!("{sys}\\System32\\cmd.exe")),
        ("Task Manager".into(), format!("{sys}\\System32\\taskmgr.exe")),
        ("Snipping Tool".into(), format!("{sys}\\System32\\snippingtool.exe")),
    ];
    // "midwall": the brown of the macOS 27 reference frame the plate was measured on.
    crate::ui::preview::render_png(&g, dir, scale);
    let walls = [("darkwall", col(0.07, 0.09, 0.14, 1.0)), ("lightwall", col(0.84, 0.81, 0.76, 1.0)), ("midwall", col(0.255, 0.184, 0.149, 1.0))];
    let mut shots: Vec<(bool, usize, WidgetStyle, bool)> = Vec::new();
    for dark in [false, true] {
        for w in 0..walls.len() {
            shots.push((dark, w, WidgetStyle::Default, false));
        }
    }
    shots.push((true, 0, WidgetStyle::Default, true));
    shots.push((false, 1, WidgetStyle::Default, true));
    for st in [WidgetStyle::Dark, WidgetStyle::Clear, WidgetStyle::Tinted] {
        shots.push((true, 0, st, false));
        shots.push((false, 1, st, false));
    }
    for (dark, w, st, mag) in shots {
        let (wname, bg) = walls[w];
        crate::ui::apptile::set_style(st);
        set_sim_backdrop(Some(bg));
        let pal = Palette::new(dark, tint, crate::config::Accent::Blue);
        let Ok(mut d) = Dock::new(&g, GlassHost::new(None, HWND::default(), true), HWND::default()) else { return "dock failed\n".into() };
        for (i, (name, src)) in apps.iter().enumerate() {
            d.items.push(Item::new(Kind::Pinned, format!("k{i}"), name.clone(), Launch::Path(src.clone()), src.clone()));
        }
        d.items.push(Item::new(Kind::Trash, "trash".into(), "Trash".into(), Launch::None, icons::TRASH_EMPTY.into()));
        d.shot_bg = Some(bg);
        if mag || wname == "midwall" {
            sample_marks(&mut d.items);
        }
        let s = scale;
        d.configure(&g, RECT { left: 0, top: 0, right: 1400, bottom: 420 }, s, size, 1.75);
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f32() < 6.0 {
            d.render(&g, &pal);
            if d.items.iter().all(|it| (it.tile_small.is_some() && it.tile_sig == it.want_sig) || it.icon_failed.is_some()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        if mag {
            let scales: Vec<f32> = d.items.iter().map(|i| i.scale).collect();
            let (lefts, _, _, _) = d.layout(&scales);
            let x = lefts.get(3).copied().unwrap_or(0.0) + d.geo.base * 0.6;
            let y = d.geo.ov_h as f32 - d.geo.pad_bottom - d.geo.base * 0.5;
            d.reset_clock();
            for _ in 0..90 {
                d.on_move(x, y);
                d.tick();
                std::thread::sleep(std::time::Duration::from_millis(8));
            }
        }
        for it in d.items.iter_mut() {
            it.icon_fade = None;
        }
        d.render(&g, &pal);
        let name = format!("dock-{}-{wname}-{}{}.png", if dark { "dark" } else { "light" }, st.key(), if mag { "-mag" } else { "" });
        let ok = d.surf.save_png(&dir.join(&name)).is_ok();
        let baked = d.items.iter().filter(|it| it.tile_small.is_some()).count();
        log.push_str(&format!("{name}: {ok} baked {baked}/{} full {:?}\n", d.items.len(), d.items.iter().map(|it| it.name.as_str()).collect::<Vec<_>>()));
    }
    set_sim_backdrop(None);
    crate::ui::apptile::set_style(WidgetStyle::Default);
    let _ = std::fs::write(dir.join("dock-render.txt"), &log);
    log
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plate_concentric() {
        // In slot units: the tile's corner plus the room from the tile to the plate's top edge
        // equals the plate's corner (HIG concentric shapes).
        let tile = 1.0 - 2.0 * ICON_INSET;
        let want = crate::ui::radii::icon(tile) + PAD_TOP + ICON_INSET;
        let got = (1.0 + PAD_TOP + PAD_BOTTOM) * crate::ui::radii::DOCK_PLATE;
        assert!((want - got).abs() < 0.01, "plate corner {got} vs concentric {want}");
    }

    #[test]
    fn a_dragged_icon_changes_place_at_the_drawn_centres() {
        // Magnified around the third slot: the neighbours' centres as drawn. At rest (slots of
        // 50) the third would be at 125.
        let c = [25.0, 85.0, 165.0, 235.0];
        let slot = |x| slot_at(c.into_iter(), x);
        assert_eq!((slot(0.0), slot(84.0), slot(86.0)), (0, 1, 2));
        assert_eq!((slot(130.0), slot(166.0), slot(999.0)), (2, 3, 4));
    }

    #[test]
    fn changed_area() {
        let r = |l, t, rr, b| RECT { left: l, top: t, right: rr, bottom: b };
        let old = [(r(0, 0, 10, 10), 3), (r(20, 0, 30, 10), 5), (r(40, 0, 50, 10), 7)];
        // The same frame: nothing to send.
        assert_eq!(changed(&old, &old), None);
        // One element moved: its old and new place.
        let new = [(r(0, 0, 10, 10), 3), (r(22, 2, 32, 12), 5), (r(40, 0, 50, 10), 7)];
        assert_eq!(changed(&old, &new), Some(r(20, 0, 32, 12)));
        // Same place, drawn differently; one element gone.
        let new = [(r(0, 0, 10, 10), 9), (r(20, 0, 30, 10), 5)];
        assert_eq!(changed(&old, &new), Some(r(0, 0, 50, 10)));
        // Fingerprint 0 always counts as changed.
        let live = [(r(5, 5, 6, 6), 0)];
        assert_eq!(changed(&live, &live), Some(r(5, 5, 6, 6)));
    }

    #[test]
    fn pass_bounds() {
        // Listing pads to whole pixels plus one for antialiasing; drawing culls outside the clip.
        let mut p = Pass::list();
        assert!(!p.want(rf(1.5, 2.25, 3.5, 4.0), 1));
        assert_eq!(p.marks.unwrap()[0].0, RECT { left: 0, top: 1, right: 5, bottom: 5 });
        let mut p = Pass::draw(Some(RECT { left: 10, top: 10, right: 20, bottom: 20 }));
        assert!(p.want(rf(5.0, 5.0, 9.5, 9.5), 1));
        assert!(!p.want(rf(0.0, 0.0, 8.0, 8.0), 1));
        assert!(Pass::draw(None).want(rf(0.0, 0.0, 1.0, 1.0), 1));
    }
}
