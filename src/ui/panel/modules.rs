//! Control Center's modules (ADR-044): which ones, in what order and size (`control_center` in
//! config.ini), how they are packed into the grid, and Edit Controls: drag to rearrange, the
//! corner buttons to remove and resize, the list below to add.
//!
//! The grid has four columns of square units. Modules go in order into the first free place
//! (`pack`), so a small one also fills a gap further up, as on macOS.

use super::*;
use crate::ui::motion::Spring;

/// Element ids 3300..3410 belong to this module.
pub(super) const A_EDIT: u32 = 3300;
const A_EDIT_DONE: u32 = 3301;
const A_EDIT_RESET: u32 = 3302;
const A_SHOT: u32 = 3303;
/// + `Module` index: the module (drag, ←/→, Delete), its corner buttons, its row under "Add".
const A_EDIT_MOD: u32 = 3310;
const A_EDIT_DEL: u32 = 3330;
const A_EDIT_SIZE: u32 = 3350;
const A_EDIT_ADD: u32 = 3370;
/// + `Module` index: the label of a wide module opens its view.
const A_MOD_MORE: u32 = 3390;
const A_END: u32 = 3410;

const G_MIC: char = '\u{E720}';
pub(super) const G_MIC_OFF: char = '\u{F781}';
const G_SHOT: char = '\u{E7C5}';

pub(super) fn owns(id: u32) -> bool {
    (A_EDIT..A_END).contains(&id)
}

/// A module to grab in Edit Controls.
pub(super) fn is_module(id: u32) -> bool {
    (A_EDIT_MOD..A_EDIT_DEL).contains(&id)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Module {
    /// Wi‑Fi, Bluetooth and Mobile Hotspot.
    Connectivity,
    Focus,
    Dark,
    Mirroring,
    Display,
    Sound,
    Playing,
    // Not there by default.
    Night,
    Mic,
    Hdr,
    Screenshot,
}

/// Units taken: columns and rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Size {
    Small,
    Wide,
    Large,
    /// The whole width, at a slider module's height.
    Full,
}

impl Size {
    fn key(self) -> &'static str {
        match self {
            Size::Small => "small",
            Size::Wide => "wide",
            Size::Large => "large",
            Size::Full => "full",
        }
    }

    fn units(self) -> (usize, usize) {
        match self {
            Size::Small => (1, 1),
            Size::Wide => (2, 1),
            Size::Large => (2, 2),
            Size::Full => (4, 1),
        }
    }
}

impl Module {
    pub const ALL: [Module; 11] =
        [Module::Connectivity, Module::Focus, Module::Dark, Module::Mirroring, Module::Display, Module::Sound, Module::Playing, Module::Night, Module::Mic, Module::Hdr, Module::Screenshot];

    /// Its name in `control_center`.
    fn key(self) -> &'static str {
        match self {
            Module::Connectivity => "connectivity",
            Module::Focus => "focus",
            Module::Dark => "darkmode",
            Module::Mirroring => "mirroring",
            Module::Display => "display",
            Module::Sound => "sound",
            Module::Playing => "nowplaying",
            Module::Night => "nightshift",
            Module::Mic => "microphone",
            Module::Hdr => "hdr",
            Module::Screenshot => "screenshot",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Module::Connectivity => "Connectivity",
            Module::Focus => "Focus",
            Module::Dark => "Dark Mode",
            Module::Mirroring => "Screen Mirroring",
            Module::Display => "Display",
            Module::Sound => "Sound",
            Module::Playing => "Now Playing",
            Module::Night => "Night Shift",
            Module::Mic => "Mute Microphone",
            Module::Hdr => "HDR",
            Module::Screenshot => "Screenshot",
        }
    }

    /// The two lines under a small module.
    fn short(self) -> [&'static str; 2] {
        match self {
            Module::Dark => ["Dark", "Mode"],
            Module::Mirroring => ["Screen", "Mirroring"],
            Module::Night => ["Night", "Shift"],
            Module::Mic => ["Mute", "Mic"],
            m => [m.title(), ""],
        }
    }

    fn glyph(self) -> char {
        match self {
            Module::Connectivity => G_WIFI,
            Module::Focus => G_MOON,
            Module::Dark => G_DARK,
            Module::Mirroring => G_MIRROR,
            Module::Display => G_SUN,
            Module::Sound => G_VOL,
            Module::Playing => G_MUSIC,
            Module::Night => G_NIGHT,
            Module::Mic => G_MIC_OFF,
            Module::Hdr => G_HDR,
            Module::Screenshot => G_SHOT,
        }
    }

    /// The sizes it comes in, its own first.
    fn sizes(self) -> &'static [Size] {
        match self {
            Module::Connectivity => &[Size::Large],
            Module::Focus => &[Size::Wide, Size::Small],
            Module::Display | Module::Sound => &[Size::Full, Size::Wide],
            Module::Playing => &[Size::Full, Size::Large],
            _ => &[Size::Small, Size::Wide],
        }
    }

    fn index(self) -> u32 {
        Module::ALL.iter().position(|m| *m == self).unwrap_or(0) as u32
    }

    fn of(id: u32, base: u32) -> Option<Module> {
        Module::ALL.get(id.checked_sub(base)? as usize).copied()
    }
}

type Item = (Module, Size);

/// The grid nobody changed: connectivity and Focus on top, two small ones, then the wide ones.
fn default_items() -> Vec<Item> {
    Module::ALL[..7].iter().map(|m| (*m, m.sizes()[0])).collect()
}

/// `control_center` as a list of modules: "focus, sound:wide". Empty = the default, "none" = no
/// module. Names this version doesn't know and repeats count for nothing.
fn parse(names: &[String]) -> Vec<Item> {
    if names.is_empty() {
        return default_items();
    }
    let mut v: Vec<Item> = Vec::new();
    for n in names {
        let (key, size) = n.split_once(':').unwrap_or((n, ""));
        let Some(m) = Module::ALL.into_iter().find(|m| m.key().eq_ignore_ascii_case(key.trim())) else { continue };
        if v.iter().any(|i| i.0 == m) {
            continue;
        }
        let size = m.sizes().iter().copied().find(|s| s.key().eq_ignore_ascii_case(size.trim())).unwrap_or(m.sizes()[0]);
        v.push((m, size));
    }
    v
}

/// `control_center` for `items`; names only a newer version knows stay at the end.
fn names(items: &[Item], old: &[String]) -> Vec<String> {
    let known = |n: &String| {
        let key = n.split(':').next().unwrap_or(n).trim();
        key.eq_ignore_ascii_case("none") || Module::ALL.iter().any(|m| m.key().eq_ignore_ascii_case(key))
    };
    let other: Vec<String> = old.iter().filter(|n| !known(n)).cloned().collect();
    // (With a newer version's name after it, the default order has to be spelled out.)
    if items == default_items() && other.is_empty() {
        return Vec::new();
    }
    let mut v: Vec<String> = items.iter().map(|(m, s)| if *s == m.sizes()[0] { m.key().to_string() } else { format!("{}:{}", m.key(), s.key()) }).collect();
    if v.is_empty() {
        v.push("none".into());
    }
    v.extend(other);
    v
}

/// Where the modules go, in units: (column, row) for each, and for every row whether a
/// full-width module fills it.
fn pack(sizes: &[Size]) -> (Vec<(usize, usize)>, Vec<bool>) {
    let mut grid: Vec<[bool; 4]> = Vec::new();
    let mut at = Vec::with_capacity(sizes.len());
    let mut fulls = Vec::new();
    for size in sizes {
        let (w, h) = size.units();
        let mut row = 0;
        let c = loop {
            while grid.len() < row + h {
                grid.push([false; 4]);
            }
            // (Wide ones start at the left edge or the middle: the columns stay in line.)
            let free = (0..=4 - w).step_by(if w == 1 { 1 } else { 2 }).find(|c| grid[row..row + h].iter().all(|r| r[*c..c + w].iter().all(|t| !t)));
            match free {
                Some(c) => break c,
                None => row += 1,
            }
        };
        for r in &mut grid[row..row + h] {
            r[c..c + w].fill(true);
        }
        if *size == Size::Full {
            fulls.push(row);
        }
        at.push((c, row));
    }
    let used = grid.iter().rposition(|r| r.iter().any(|t| *t)).map_or(0, |r| r + 1);
    (at, (0..used).map(|r| fulls.contains(&r)).collect())
}

/// `item` moved to where `target` is now (the others close up).
fn moved(items: &[Item], item: Module, target: Module) -> Vec<Item> {
    let at = |m: Module| items.iter().position(|i| i.0 == m);
    let (Some(from), Some(to)) = (at(item), at(target)) else { return items.to_vec() };
    let mut v = items.to_vec();
    let it = v.remove(from);
    v.insert(to, it);
    v
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    Remove,
    Resize,
}

/// A module as laid out in Edit Controls: its elements and how far off its place it still is.
struct Group {
    m: Module,
    els: std::ops::Range<usize>,
    home: D2D_RECT_F,
    x: Spring,
    y: Spring,
    /// The offset its elements are drawn at now.
    put: (f32, f32),
}

struct Drag {
    m: Module,
    /// Pointer minus the module's corner when it was grabbed.
    grab: (f32, f32),
    at: (f32, f32),
    /// It really moves (a click with a shaky hand doesn't).
    moved: bool,
    /// The module it changed places with last: not again until the pointer has left it.
    over: Option<Module>,
}

pub(super) struct Grid {
    items: Vec<Item>,
    /// `control_center` as read or last saved.
    raw: Vec<String>,
    /// The list changed: the app saves it (`take_modules`).
    dirty: bool,
    drag: Option<Drag>,
    groups: Vec<Group>,
}

impl Default for Grid {
    fn default() -> Self {
        Grid { items: default_items(), raw: Vec::new(), dirty: false, drag: None, groups: Vec::new() }
    }
}

impl Grid {
    pub fn has(&self, m: Module) -> bool {
        self.items.iter().any(|i| i.0 == m)
    }
}

/// Height of a full-width module (DIP).
const FULL_H: f32 = 64.0;

/// One unit of the grid (px).
fn unit(s: f32) -> f32 {
    let (p, gap) = (12.0 * s, 10.0 * s);
    let cw = (CC_W * s - p * 2.0 - gap) / 2.0;
    (cw - gap) / 2.0
}

/// A module's place on the grid; `rows` = where each row starts.
fn slot_rect(size: Size, (c, row): (usize, usize), rows: &[f32], s: f32) -> D2D_RECT_F {
    let (p, gap) = (12.0 * s, 10.0 * s);
    let u = unit(s);
    let y = rows[row];
    if size == Size::Full {
        return rf(p, y, CC_W * s - p, y + FULL_H * s);
    }
    let (w, h) = size.units();
    let x = p + c as f32 * (u + gap);
    rf(x, y, x + w as f32 * u + (w - 1) as f32 * gap, y + h as f32 * u + (h - 1) as f32 * gap)
}

impl Panel {
    /// The modules from the settings (before the Control Center opens).
    pub fn set_modules(&mut self, names: &[String]) {
        if self.grid.raw != names && !self.grid.dirty {
            self.grid.raw = names.to_vec();
            self.grid.items = parse(names);
        }
    }

    /// Edit Controls changed the modules: `control_center` to save.
    pub fn take_modules(&mut self) -> Option<Vec<String>> {
        // (Not at every step of a drag.)
        if self.grid.drag.is_some() || !std::mem::take(&mut self.grid.dirty) {
            return None;
        }
        self.grid.raw = names(&self.grid.items, &self.grid.raw);
        Some(self.grid.raw.clone())
    }

    // ------------------------------------------------------------ the grid

    /// The module grid and the "Edit Controls" button.
    pub(super) fn cc_main(&mut self) -> (f32, f32) {
        let s = self.s;
        let y = self.cc_grid(12.0 * s, false);
        let mid = CC_W * s / 2.0;
        // (Its own piece of glass is a little taller than the plain text on the panel.)
        let up = if self.tiled() { 3.0 } else { 0.0 } * s;
        let r = rf(mid - 52.0 * s, y - 3.0 * s, mid + 52.0 * s, y + 19.0 * s + up);
        if self.tiled() {
            self.els.push(El::Pill(r));
        }
        self.els.push(El::Row { r, id: A_EDIT });
        self.text(r, "Edit Controls", Font::Small, true, Align::Center);
        (CC_W, y + 27.0 * s)
    }

    /// The modules from `top` on; returns where the next thing goes. `edit` = as pictures of
    /// themselves, with their corner buttons.
    fn cc_grid(&mut self, top: f32, edit: bool) -> f32 {
        let s = self.s;
        let gap = 10.0 * s;
        let items = self.grid.items.clone();
        let (at, full) = pack(&items.iter().map(|i| i.1).collect::<Vec<_>>());
        // What Windows refused stands under the switches it is about, where no module is cut
        // (on top without them: Night Shift can say something too).
        let refused = (!edit).then(|| {
            let crossed = |r: usize| items.iter().zip(&at).any(|(i, a)| a.1 < r && a.1 + i.1.units().1 > r);
            let from = items.iter().position(|i| i.0 == Module::Connectivity).map_or(0, |k| at[k].1 + 2);
            (from..full.len()).find(|r| !crossed(*r)).unwrap_or(full.len())
        });
        let (mut rows, mut y) = (Vec::with_capacity(full.len()), top);
        for (r, f) in full.iter().enumerate() {
            if refused == Some(r) {
                y = self.refused_cards(y);
            }
            rows.push(y);
            y += if *f { FULL_H * s } else { unit(s) } + gap;
        }
        if refused == Some(full.len()) {
            y = self.refused_cards(y);
        }
        let held = self.grid.drag.as_ref().filter(|d| d.moved).map(|d| d.m);
        // (The dragged one last: over the others.)
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|k| Some(items[*k].0) == held);
        for k in order {
            let (m, size) = items[k];
            let r = slot_rect(size, at[k], &rows, s);
            if edit {
                self.edit_module(m, size, r, held == Some(m));
            } else {
                self.module(m, size, r);
            }
        }
        y
    }

    fn module(&mut self, m: Module, size: Size, r: D2D_RECT_F) {
        match (m, size) {
            (Module::Connectivity, _) => self.mod_connectivity(r),
            (Module::Display, _) => {
                let v = if let Bright::Value(v) = self.bright { Some(v) } else { None };
                let note = (self.bright == Bright::Unsupported).then_some("Not Supported");
                self.cc_slider_card(r, "Display", A_DISPLAY_MORE, A_BRIGHT, v, G_SUN, false, note, None);
            }
            (Module::Sound, _) => {
                let muted = self.vol.map(|v| v.1).unwrap_or(false);
                let note = self.vol.is_none().then_some("No Output Device");
                let out = self.outputs.iter().find(|o| o.default).map(|o| cc::out_glyph(o.kind)).unwrap_or(G_SPEAKERS);
                self.cc_slider_card(r, "Sound", A_SOUND_MORE, A_VOL, self.vol.map(|v| v.0), if muted { G_MUTE } else { G_VOL }, muted, note, (size == Size::Full).then_some(out));
            }
            (Module::Playing, Size::Large) => self.cc_media_large(r),
            (Module::Playing, _) => self.cc_media(r),
            _ => self.mod_toggle(m, size, r),
        }
    }

    /// Wi‑Fi, Bluetooth and Mobile Hotspot in one card.
    fn mod_connectivity(&mut self, r: D2D_RECT_F) {
        let s = self.s;
        self.els.push(El::Card(r));
        let (wifi_sub, bt_sub, hot_sub) = (self.wifi_sub(), self.bt_sub(), self.hot_sub());
        let hot_on = self.hotspot.as_ref().map(|h| h.on).unwrap_or(false);
        let items: [(char, &str, String, bool, bool, u32, u32); 3] = [
            (G_WIFI, "Wi‑Fi", wifi_sub, self.wifi.present && self.wifi.radio_on, self.wifi_pending.is_some(), A_WIFI, A_WIFI_MORE),
            (G_BT, "Bluetooth", bt_sub, self.bt == Some(true), self.bt_pending.is_some(), A_BT, A_BT_MORE),
            (G_HOTSPOT, "Mobile Hotspot", hot_sub, hot_on, self.hotspot_pending.is_some(), A_HOT, A_HOT_MORE),
        ];
        let rh = (r.bottom - r.top - 12.0 * s) / 3.0;
        for (i, (ch, title, sub, on, pending, toggle, more)) in items.into_iter().enumerate() {
            let ry = r.top + 6.0 * s + i as f32 * rh;
            self.cc_item(rf(r.left + 4.0 * s, ry, r.right - 4.0 * s, ry + rh), ch, title, sub, on, pending, toggle, more);
        }
    }

    /// A module that is one switch: (glyph, on, pending, what it says when wide, its toggle).
    fn mod_state(&self, m: Module) -> (char, bool, bool, String, u32) {
        let on_off = |on: bool| if on { "On" } else { "Off" }.to_string();
        match m {
            Module::Focus => {
                let sub = match (self.focus, self.focus_loaded) {
                    (Some(on), _) => on_off(on),
                    (None, true) => "Notifications…".into(),
                    (None, false) => String::new(),
                };
                (G_MOON, self.focus == Some(true), self.focus_pending.is_some(), sub, A_FOCUS)
            }
            Module::Dark => (G_DARK, self.dark, false, on_off(self.dark), A_DARK),
            Module::Mirroring => {
                let (on, sub) = self.mirror_sub();
                (G_MIRROR, on, false, sub, A_MIRROR)
            }
            Module::Night => {
                let on = self.disp.night.as_ref().is_some_and(|n| n.on);
                (G_NIGHT, on, false, self.disp.night.as_ref().map(display::night_subtitle).unwrap_or_default(), A_NIGHT)
            }
            Module::Hdr => {
                let hdr = self.disp.displays.as_ref().and_then(|d| d.hdr.as_ref());
                let on = self.disp.hdr_pending.unwrap_or(hdr.is_some_and(|h| h.on));
                let none = self.disp.displays.is_some() && hdr.is_none();
                let sub = if none {
                    "Not Supported".into()
                } else if self.disp.hdr_failed {
                    "Couldn’t switch".into()
                } else {
                    on_off(on)
                };
                (G_HDR, on, none || self.disp.hdr_pending.is_some(), sub, if hdr.is_some() { A_HDR } else { 0 })
            }
            Module::Mic => {
                let (muted, sub, there) = self.mic_state();
                (if muted { G_MIC_OFF } else { G_MIC }, muted, !there || self.mix.mic_pending(), sub, if there { sound::A_MIC } else { 0 })
            }
            _ => (m.glyph(), false, false, String::new(), A_SHOT),
        }
    }

    /// The view a wide module's label opens.
    fn mod_view(m: Module) -> Option<CcView> {
        Some(match m {
            Module::Connectivity => CcView::Wifi,
            Module::Focus => CcView::Focus,
            Module::Mirroring => CcView::Mirror,
            Module::Dark | Module::Night | Module::Hdr | Module::Display => CcView::Display,
            Module::Mic | Module::Sound => CcView::Sound,
            Module::Playing => CcView::Playing,
            Module::Screenshot => return None,
        })
    }

    fn mod_toggle(&mut self, m: Module, size: Size, r: D2D_RECT_F) {
        let s = self.s;
        let (ch, on, pending, sub, id) = self.mod_state(m);
        self.els.push(if size == Size::Wide { El::Pill(r) } else { El::Card(r) });
        if size == Size::Wide {
            // Without a view of its own the whole module is the button: one stop for the keyboard.
            let (toggle, more) = match m {
                Module::Focus => (id, A_FOCUS_MORE),
                // (Its toggle is its view: the display mode is in there.)
                Module::Mirroring => (0, id),
                _ if Self::mod_view(m).is_some() => (id, A_MOD_MORE + m.index()),
                _ => (0, id),
            };
            let ir = rf(r.left + 4.0 * s, r.top + 4.0 * s, r.right - 4.0 * s, r.bottom - 4.0 * s);
            // (Its full name doesn't fit next to the switch.)
            let title = if m == Module::Mic { "Mute Mic" } else { m.title() };
            self.cc_item(ir, ch, title, sub, on, pending, toggle, more);
            return;
        }
        self.els.push(El::Row { r: rf(r.left + 3.0 * s, r.top + 3.0 * s, r.right - 3.0 * s, r.bottom - 3.0 * s), id });
        // macOS 1×1 control: a round toggle (glass off, accent on) over a two-line label. The state
        // lives in the toggle; Screen Mirroring's display mode is in its view.
        let d = 32.0 * s;
        let cx = (r.left + r.right - d) / 2.0;
        let short = m.short();
        let cy = r.top + if short[1].is_empty() { 9.0 } else { 6.0 } * s;
        self.els.push(El::Circle { r: rf(cx, cy, cx + d, cy + d), ch, on, flat: false, wifi: None, id: 0, pending });
        // (The boxes overlap so descenders are never clipped.)
        for (k, t) in short.into_iter().filter(|t| !t.is_empty()).enumerate() {
            let ty = cy + d + 2.0 * s + k as f32 * 12.5 * s;
            self.text(rf(r.left + 2.0 * s, ty, r.right - 2.0 * s, ty + 15.0 * s), t, Font::Tiny, id == 0, Align::Center);
        }
    }

    /// The view that belongs to the module element `id` (a right-click on it).
    pub(super) fn module_view(&self, id: u32) -> Option<CcView> {
        match id {
            A_NIGHT | A_HDR => Some(CcView::Display),
            sound::A_MIC => Some(CcView::Sound),
            _ => Module::of(id, A_MOD_MORE).and_then(Self::mod_view),
        }
    }

    // ------------------------------------------------------------ Edit Controls

    pub(super) fn cc_edit(&mut self) -> (f32, f32) {
        let s = self.s;
        let (l, r) = (12.0 * s, CC_W * s - 12.0 * s);
        let y = self.cc_header("Edit Controls", None);
        let mut y = self.cc_grid(y + 4.0 * s, true);

        let free: Vec<Module> = Module::ALL.into_iter().filter(|m| !self.grid.has(*m)).collect();
        if !free.is_empty() {
            y = self.cc_label(y + 2.0 * s, "Add a Control") + 2.0 * s;
            let (h, w) = (34.0 * s, (r - l - 6.0 * s) / 2.0);
            for (k, m) in free.iter().enumerate() {
                let (x, ry) = (l + (k % 2) as f32 * (w + 6.0 * s), y + (k / 2) as f32 * h);
                self.els.push(El::Row { r: rf(x, ry, x + w, ry + h), id: A_EDIT_ADD + m.index() });
                let d = 24.0 * s;
                let cy = ry + h / 2.0;
                self.els.push(El::Circle { r: rf(x + 4.0 * s, cy - d / 2.0, x + 4.0 * s + d, cy + d / 2.0), ch: m.glyph(), on: false, flat: false, wifi: None, id: 0, pending: false });
                self.text(rf(x + 34.0 * s, ry, x + w - 2.0 * s, ry + h), m.title(), Font::Small, false, Align::Left);
            }
            y += free.len().div_ceil(2) as f32 * h + 8.0 * s;
        }

        let (bh, bw) = (28.0 * s, (r - l - 8.0 * s) / 2.0);
        let changed = self.grid.items != default_items();
        self.els.push(El::Button { r: rf(l, y, l + bw, y + bh), t: "Reset".into(), style: if changed { Btn::Plain } else { Btn::Disabled }, id: if changed { A_EDIT_RESET } else { 0 } });
        self.els.push(El::Button { r: rf(r - bw, y, r, y + bh), t: "Done".into(), style: Btn::Prominent, id: A_EDIT_DONE });
        (CC_W, y + bh + 12.0 * s)
    }

    /// A module as a picture of itself, to grab, resize and remove.
    fn edit_module(&mut self, m: Module, size: Size, r: D2D_RECT_F, held: bool) {
        let s = self.s;
        if held {
            self.els.push(El::Slot(r));
        }
        let at = self.els.len();
        if held {
            self.els.push(El::Lift(r));
        }
        self.module(m, size, r);
        for e in &mut self.els[at..] {
            e.still();
        }
        self.els.push(El::Row { r, id: A_EDIT_MOD + m.index() });
        if !held {
            // (The second one further out: a small module's label reaches into that corner.)
            let (d, out, far) = (18.0 * s, 4.0 * s, 6.0 * s);
            self.els.push(El::Badge { r: rf(r.left - out, r.top - out, r.left - out + d, r.top - out + d), kind: Badge::Remove, id: A_EDIT_DEL + m.index() });
            if m.sizes().len() > 1 {
                self.els.push(El::Badge { r: rf(r.right + far - d, r.bottom + far - d, r.right + far, r.bottom + far), kind: Badge::Resize, id: A_EDIT_SIZE + m.index() });
            }
        }
        self.grid.groups.push(Group { m, els: at..self.els.len(), home: r, x: Spring::at(0.0), y: Spring::at(0.0), put: (0.0, 0.0) });
    }

    /// Before the elements are built again: where each module is drawn now.
    pub(super) fn edit_was(&mut self) -> Vec<(Module, f32, f32)> {
        self.grid.groups.drain(..).map(|g| (g.m, g.home.left + g.put.0, g.home.top + g.put.1)).collect()
    }

    /// The new layout is there: each module starts from where it was drawn (`was`) and glides to
    /// its place; the dragged one stays under the pointer.
    pub(super) fn edit_from(&mut self, was: &[(Module, f32, f32)]) {
        if !(crate::ui::appearance::reduce_motion() || self.offscreen) {
            for g in &mut self.grid.groups {
                if let Some((_, x, y)) = was.iter().find(|w| w.0 == g.m) {
                    g.x = Spring::at(x - g.home.left);
                    g.y = Spring::at(y - g.home.top);
                    g.x.set(0.0);
                    g.y.set(0.0);
                }
            }
        }
        self.edit_put();
    }

    /// Put the modules' elements where the springs (or the pointer) have them.
    fn edit_put(&mut self) {
        let drag = self.grid.drag.as_ref().filter(|d| d.moved).map(|d| (d.m, d.at.0 - d.grab.0, d.at.1 - d.grab.1));
        for g in &mut self.grid.groups {
            let held = drag.filter(|d| d.0 == g.m);
            if let Some((_, x, y)) = held {
                g.x = Spring::at(x - g.home.left);
                g.y = Spring::at(y - g.home.top);
            }
            let (dx, dy) = (g.x.x - g.put.0, g.y.x - g.put.1);
            if dx != 0.0 || dy != 0.0 {
                g.put = (g.x.x, g.y.x);
                // (Opening panels draw their content once and scale that.)
                self.bloom_bmp = None;
                for e in &mut self.els[g.els.clone()] {
                    e.shift_by(dx, dy);
                }
            }
            if !self.offscreen && held.is_none() && g.put != (0.0, 0.0) {
                self.anim_kick = true;
            }
        }
    }

    /// One frame of the modules' glide. true = still moving.
    pub(super) fn edit_step(&mut self, dt: f32) -> bool {
        let curve = crate::ui::motion::snappy(0.34);
        let drag = self.grid.drag.as_ref().filter(|d| d.moved).map(|d| d.m);
        let mut moving = false;
        for g in self.grid.groups.iter_mut().filter(|g| Some(g.m) != drag) {
            if g.put != (0.0, 0.0) || g.x.x != 0.0 || g.y.x != 0.0 {
                g.x.step(curve, dt, 0.2);
                g.y.step(curve, dt, 0.2);
                moving = true;
            }
        }
        if moving {
            self.edit_put();
        }
        moving
    }

    /// Leaving the view, or the panel closes: a drag ends where it is.
    pub(super) fn edit_end(&mut self) {
        if self.grid.drag.take().is_some() {
            self.edit_release();
        }
        self.grid.groups.clear();
    }

    fn edit_release(&self) {
        if !self.offscreen {
            unsafe {
                if GetCapture() == self.fg {
                    let _ = ReleaseCapture();
                }
            }
        }
    }

    /// A press on a module in Edit Controls. true = it may become a drag. (`x`, `y` as `els`.)
    pub(super) fn edit_down(&mut self, id: u32, x: f32, y: f32) -> bool {
        let Some(m) = Module::of(id, A_EDIT_MOD).filter(|_| id < A_EDIT_DEL) else { return false };
        let Some(g) = self.grid.groups.iter().find(|g| g.m == m) else { return false };
        self.grid.drag = Some(Drag { m, grab: (x - g.home.left - g.put.0, y - g.home.top - g.put.1), at: (x, y), moved: false, over: None });
        if !self.offscreen {
            unsafe {
                SetCapture(self.fg);
            }
        }
        true
    }

    /// The pointer moved with a module held. true = handled.
    pub(super) fn edit_move(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> bool {
        let s = self.s;
        let Some(d) = &mut self.grid.drag else { return false };
        if !d.moved && (x - d.at.0).abs().max((y - d.at.1).abs()) < 4.0 * s {
            return true;
        }
        let first = !std::mem::replace(&mut d.moved, true);
        d.at = (x, y);
        let (m, corner, last) = (d.m, (x - d.grab.0, y - d.grab.1), d.over);
        let Some(home) = self.grid.groups.iter().find(|g| g.m == m).map(|g| g.home) else { return true };
        let mid = (corner.0 + (home.right - home.left) / 2.0, corner.1 + (home.bottom - home.top) / 2.0);
        // Over another module (with its middle, or the pointer itself): it takes that place.
        let on = |x: f32, y: f32| self.grid.groups.iter().find(|g| g.m != m && wg::inside(&g.home, x, y)).map(|g| g.m);
        let over = on(mid.0, mid.1).or_else(|| on(x, y));
        if let Some(d) = &mut self.grid.drag {
            d.over = over;
        }
        match over.filter(|o| Some(*o) != last) {
            Some(o) => {
                let items = moved(&self.grid.items, m, o);
                self.set_items(items);
                self.relayout(g, pal);
                // What came under the pointer now didn't get there by the pointer's own move.
                let on = |x: f32, y: f32| self.grid.groups.iter().find(|g| g.m != m && wg::inside(&g.home, x, y)).map(|g| g.m);
                let over = on(mid.0, mid.1).or_else(|| on(x, y));
                if let Some(d) = &mut self.grid.drag {
                    d.over = over;
                }
            }
            None if first => self.relayout(g, pal),
            None => {
                self.edit_put();
                self.render(g, pal);
            }
        }
        true
    }

    /// The button was let go (or the capture lost). true = a module was held.
    pub(super) fn edit_up(&mut self, g: &Gfx, pal: &Palette) -> bool {
        let Some(d) = self.grid.drag.take() else { return false };
        self.edit_release();
        self.pressed = None;
        if d.moved {
            // It glides from the pointer into its place.
            self.relayout(g, pal);
        } else {
            self.render(g, pal);
        }
        true
    }

    fn set_items(&mut self, items: Vec<Item>) {
        if items != self.grid.items {
            self.grid.items = items;
            self.grid.dirty = true;
        }
    }

    /// Keys on a module in Edit Controls: ←/→ move it, Delete takes it out. true = handled.
    pub(super) fn edit_key(&mut self, g: &Gfx, pal: &Palette, vk: VIRTUAL_KEY) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_BACK, VK_DELETE};
        if self.kind != Some(PanelKind::Control) || self.view != CcView::Edit {
            return false;
        }
        let Some(m) = self.kbd_focus.filter(|f| (A_EDIT_MOD..A_EDIT_DEL).contains(f)).and_then(|f| Module::of(f, A_EDIT_MOD)) else { return false };
        let Some(k) = self.grid.items.iter().position(|i| i.0 == m) else { return false };
        let mut items = self.grid.items.clone();
        match vk {
            VK_LEFT if k > 0 => items.swap(k, k - 1),
            VK_RIGHT if k + 1 < items.len() => items.swap(k, k + 1),
            VK_DELETE | VK_BACK => {
                items.remove(k);
                self.kbd_focus = items.get(k).or(items.last()).map(|i| A_EDIT_MOD + i.0.index());
            }
            // (Return on a module: nothing to press.)
            VK_LEFT | VK_RIGHT | VK_SPACE | VK_RETURN => return true,
            _ => return false,
        }
        self.set_items(items);
        self.relayout(g, pal);
        true
    }

    /// A click on one of this file's elements.
    pub(super) fn modules_click(&mut self, g: &Gfx, pal: &Palette, id: u32) -> Option<Ext> {
        let mut items = self.grid.items.clone();
        match id {
            A_EDIT => {
                self.set_view(g, pal, CcView::Edit);
                return None;
            }
            A_EDIT_DONE => {
                self.set_view(g, pal, CcView::Main);
                return None;
            }
            A_SHOT => return Some(Ext::Uri("ms-screenclip:")),
            A_EDIT_RESET => items = default_items(),
            n if n >= A_MOD_MORE => {
                if let Some(v) = self.module_view(n) {
                    self.set_view(g, pal, v);
                }
                return None;
            }
            n if n >= A_EDIT_ADD => {
                let m = Module::of(n, A_EDIT_ADD)?;
                items.push((m, m.sizes()[0]));
                // (The focus ring goes along: the button pressed is gone.)
                self.kbd_focus = self.kbd_focus.map(|_| A_EDIT_MOD + m.index());
            }
            n if n >= A_EDIT_SIZE => {
                let m = Module::of(n, A_EDIT_SIZE)?;
                let it = items.iter_mut().find(|i| i.0 == m)?;
                let k = m.sizes().iter().position(|z| *z == it.1).unwrap_or(0);
                it.1 = m.sizes()[(k + 1) % m.sizes().len()];
            }
            n if n >= A_EDIT_DEL => {
                let m = Module::of(n, A_EDIT_DEL)?;
                let k = items.iter().position(|i| i.0 == m)?;
                items.remove(k);
                let next = items.get(k).or(items.last()).map(|i| A_EDIT_MOD + i.0.index());
                self.kbd_focus = self.kbd_focus.and(next);
            }
            _ => return None,
        }
        self.set_items(items);
        // A new one's state (the microphone, Night Shift) is read from now on.
        if !self.offscreen {
            self.mic_sync(true);
            self.refresh_fast(PanelKind::Control);
        }
        self.relayout(g, pal);
        None
    }

    /// For the off-screen renders: this list, and one module in the hand.
    #[cfg(aroot_dev)]
    pub(super) fn grid_sample(&mut self, names: &[&str], drag: Option<(Module, (f32, f32))>) {
        self.grid.items = parse(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        let s = self.s;
        self.grid.drag = drag.map(|(m, at)| Drag { m, grab: (30.0 * s, 30.0 * s), at: (at.0 * s, at.1 * s), moved: true, over: None });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_default_grid_is_the_one_it_always_was() {
        let (at, full) = pack(&parse(&[]).iter().map(|i| i.1).collect::<Vec<_>>());
        assert_eq!(at, [(0, 0), (2, 0), (2, 1), (3, 1), (0, 2), (0, 3), (0, 4)]);
        assert_eq!(full, [false, false, true, true, true]);
    }

    #[test]
    fn modules_fill_gaps_and_never_overlap() {
        use Size::*;
        // A small one after a full-width one goes up into the gap.
        assert_eq!(pack(&[Wide, Full, Small, Small]).0, [(0, 0), (0, 1), (2, 0), (3, 0)]);
        assert_eq!(pack(&[Small, Large]).0, [(0, 0), (2, 0)]);
        assert_eq!(pack(&[]), (vec![], vec![]));
        // Every turn of a mix: inside the grid, no two on one unit, full rows alone.
        let mix = [Large, Wide, Small, Small, Full, Large, Full, Small];
        for turn in 0..mix.len() {
            for flip in [false, true] {
                let mut v = mix.to_vec();
                v.rotate_left(turn);
                if flip {
                    v.reverse();
                }
                let (at, full) = pack(&v);
                let mut taken = std::collections::HashSet::new();
                for (size, (c, r)) in v.iter().zip(at) {
                    let (w, h) = size.units();
                    assert!(c + w <= 4 && r + h <= full.len());
                    for x in c..c + w {
                        for (y, f) in full.iter().enumerate().skip(r).take(h) {
                            assert!(taken.insert((x, y)), "{v:?}");
                            assert_eq!(*f, *size == Full);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_list_survives_a_round_trip() {
        assert_eq!(names(&default_items(), &[]), Vec::<String>::new());
        let v = parse(&list(&["Sound:wide", "focus", "sound", "later:big", "microphone:huge"]));
        assert_eq!(v, [(Module::Sound, Size::Wide), (Module::Focus, Size::Wide), (Module::Mic, Size::Small)]);
        assert_eq!(names(&v, &list(&["later:big", "focus"])), ["sound:wide", "focus", "microphone", "later:big"]);
        assert_eq!(parse(&names(&v, &[])), v);
        // Everything taken out stays out.
        assert_eq!(names(&[], &[]), ["none"]);
        assert!(parse(&list(&["none"])).is_empty());
        // The default order with a newer version's module.
        assert_eq!(parse(&names(&default_items(), &list(&["later"]))), default_items());
        for m in Module::ALL {
            for s in m.sizes() {
                assert_eq!(parse(&names(&[(m, *s)], &[])), [(m, *s)]);
            }
        }
    }

    #[test]
    fn a_module_takes_the_place_it_is_dropped_on() {
        let v = parse(&list(&["focus", "darkmode", "mirroring", "sound"]));
        let order = |v: Vec<Item>| v.iter().map(|i| i.0).collect::<Vec<_>>();
        use Module::*;
        assert_eq!(order(moved(&v, Focus, Mirroring)), [Dark, Mirroring, Focus, Sound]);
        assert_eq!(order(moved(&v, Sound, Dark)), [Focus, Sound, Dark, Mirroring]);
        assert_eq!(moved(&v, Night, Dark), v);
    }

    #[test]
    fn ids_stay_apart() {
        let n = Module::ALL.len() as u32;
        for (a, b) in [(A_EDIT_MOD, A_EDIT_DEL), (A_EDIT_DEL, A_EDIT_SIZE), (A_EDIT_SIZE, A_EDIT_ADD), (A_EDIT_ADD, A_MOD_MORE), (A_MOD_MORE, A_END)] {
            assert!(a + n <= b);
        }
    }
}

/// With a real panel, which only developer builds can make off screen.
#[cfg(all(test, aroot_dev))]
mod panel_tests {
    use super::*;

    fn panel(g: &Gfx, pal: &Palette, view: CcView) -> Panel {
        let mut p = Panel::offscreen(g, true).unwrap();
        p.sample(true);
        (p.kind, p.view) = (Some(PanelKind::Control), view);
        p.mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        (p.anchor, p.top) = ((1860, 1900), 30);
        p.relayout(g, pal);
        p
    }

    fn center(p: &Panel, id: u32) -> (f32, f32) {
        let r = p.els.iter().find_map(|e| e.rect_id().filter(|(_, i)| *i == id)).expect("shown").0;
        ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
    }

    #[test]
    fn every_control_is_one_stop_for_the_keyboard() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        for view in [CcView::Main, CcView::Edit, CcView::Sound, CcView::Playing] {
            for wide in [false, true] {
                let mut p = panel(&g, &pal, view);
                p.grid.items = Module::ALL.into_iter().map(|m| (m, if wide { *m.sizes().last().unwrap() } else { m.sizes()[0] })).collect();
                p.relayout(&g, &pal);
                let ids: Vec<u32> = p.els.iter().filter_map(|e| e.rect_id()).map(|i| i.1).collect();
                let one: std::collections::HashSet<u32> = ids.iter().copied().collect();
                assert_eq!(one.len(), ids.len(), "{view:?} {ids:?}");
            }
        }
    }

    #[test]
    fn edit_controls_removes_adds_and_resizes() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = panel(&g, &pal, CcView::Main);
        p.modules_click(&g, &pal, A_EDIT);
        assert_eq!(p.view, CcView::Edit);
        assert_eq!(p.take_modules(), None);
        for id in [A_EDIT_DEL + Module::Mirroring.index(), A_EDIT_SIZE + Module::Playing.index(), A_EDIT_ADD + Module::Mic.index()] {
            let (x, y) = center(&p, id);
            assert!(p.els.iter().rev().find_map(|e| e.hit(x, y)) == Some(id), "nothing covers it");
            p.modules_click(&g, &pal, id);
        }
        assert_eq!(p.take_modules().unwrap(), ["connectivity", "focus", "darkmode", "display", "sound", "nowplaying:large", "microphone"]);
        assert_eq!(p.take_modules(), None);
        // The pictures of the switches take no clicks.
        assert!(!p.els.iter().filter_map(|e| e.rect_id()).any(|i| i.1 == A_DARK));
        p.modules_click(&g, &pal, A_EDIT_RESET);
        assert_eq!(p.take_modules().unwrap(), Vec::<String>::new());
        p.modules_click(&g, &pal, A_EDIT_DONE);
        assert_eq!(p.view, CcView::Main);
    }

    #[test]
    fn a_full_grid_fits_a_small_display() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        for (w, h, s) in [(1366, 768, 1.25), (1920, 1080, 1.5)] {
            for view in [CcView::Main, CcView::Edit] {
                let mut p = panel(&g, &pal, view);
                p.mon = RECT { left: 0, top: 0, right: w, bottom: h };
                p.set_scale(s);
                p.grid.items = Module::ALL.into_iter().map(|m| (m, *m.sizes().iter().max_by_key(|z| z.units().0 * z.units().1).unwrap())).collect();
                p.relayout(&g, &pal);
                assert!(p.h <= (h - p.top) as f32, "{view:?} on {w}x{h}: {}", p.h);
                // The one it always was isn't made smaller.
                let mut p = panel(&g, &pal, CcView::Main);
                p.mon = RECT { left: 0, top: 0, right: w, bottom: h };
                p.set_scale(s);
                p.relayout(&g, &pal);
                assert!(p.s >= s);
            }
        }
    }

    #[test]
    fn a_module_is_dragged_and_moved_with_the_keys() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = panel(&g, &pal, CcView::Edit);
        let (from, to) = (center(&p, A_EDIT_MOD + Module::Dark.index()), center(&p, A_EDIT_MOD + Module::Mirroring.index()));
        assert!(p.edit_down(A_EDIT_MOD + Module::Dark.index(), from.0, from.1));
        assert!(p.edit_move(&g, &pal, from.0 + 1.0, from.1), "a shaky hand");
        assert!(p.edit_move(&g, &pal, to.0, to.1));
        let after = p.grid.items.clone();
        assert_eq!((after[2].0, after[3].0), (Module::Mirroring, Module::Dark));
        // Still over the same one: they don't change back and forth.
        assert!(p.edit_move(&g, &pal, to.0 + 2.0, to.1));
        assert_eq!(p.grid.items, after);
        assert_eq!(p.take_modules(), None, "saved when it is dropped");
        assert!(p.edit_up(&g, &pal));
        assert!(p.take_modules().is_some());
        assert!(!p.edit_up(&g, &pal));
        p.kbd_focus = Some(A_EDIT_MOD + Module::Dark.index());
        assert!(p.edit_key(&g, &pal, VK_LEFT));
        assert_eq!(p.grid.items[2].0, Module::Dark);
        assert!(p.edit_key(&g, &pal, windows::Win32::UI::Input::KeyboardAndMouse::VK_DELETE));
        assert!(!p.grid.has(Module::Dark));
        assert_eq!(p.kbd_focus, Some(A_EDIT_MOD + Module::Mirroring.index()), "the focus stays in the grid");
        // Everything out: the way back stays.
        p.set_items(Vec::new());
        p.view = CcView::Main;
        p.relayout(&g, &pal);
        assert!(p.els.iter().filter_map(|e| e.rect_id()).any(|i| i.1 == A_EDIT));
    }
}
