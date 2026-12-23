//! Liquid Glass menus (replace Win32 menus), built to the HIG (vault: HIG Menu Bar and Menus).
//!
//! - One level of submenus (`MenuItem::sub`), opened on hover or with →/Return, with a
//!   forgiving pointer path toward the open submenu (macOS "safe triangle").
//! - Section headers, a subtitle line (`detail`), icons, ✓ / ◆ / – marks.
//! - Alternate items while Alt (our Option key) is held: read only while our own menu has the
//!   keyboard focus (no hooks, no polling: Safety rule 2).
//! - Keyboard: arrows, Home/End, Page Up/Down, Return/Space, Esc, type-to-select.
//! - A search field row (Help menu, HIG A8): typing filters a pool of menu items into the rows
//!   below it; Return runs the highlighted one.
//! - Long menus scroll (wheel or the arrow strips) instead of running off the screen.
//! - Opens with a short fade; a chosen row blinks once, then the menu fades out (macOS feel).
//!
//! Closes automatically when it loses focus (WM_ACTIVATE): no global mouse hook. If Windows
//! refuses to make the menu the foreground window (foreground lock), a light timer watches for
//! an outside click or a focus change instead, only while open (50 ms while the user is active,
//! 500 ms after a few idle seconds: `WatchPace`).

use std::sync::Arc;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::GlassHost;
use crate::ui::gfx::*;
use crate::ui::icons::Pixels;
use crate::ui::pour::{Run, Source};
use crate::ui::textsize;
use crate::ui::widgets::fade::{self, Fade as Anim};
use crate::ui::widgets::outside::OutsideWatch;

/// Menu corner radius (DIP), shared by the glass and the blur.
pub const MENU_RADIUS: f32 = crate::ui::radii::MENU;

/// Posted to the menu window when the fallback watcher decides the menu must close.
pub const WM_APP_MENU_WATCH: u32 = WM_APP + 32;
const WATCH_TIMER: usize = 0x4D57;
/// Re-check the pointer after it left the row of the open submenu (safe-triangle grace).
pub const TIMER_SUB: usize = 0x4D58;
/// Auto-scroll while the pointer rests on a scroll arrow.
pub const TIMER_SCROLL: usize = 0x4D59;
/// Watches for an outside click or a focus change while a menu is open without the focus.
static WATCH: OutsideWatch = OutsideWatch::new(WM_APP_MENU_WATCH, WATCH_TIMER);

/// Mark drawn in the leading column.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    None,
    /// ✓ an attribute that is on / the current window.
    Check,
    /// ◆ a minimized window (macOS Window menu).
    Diamond,
}

#[derive(Clone)]
pub enum MenuIcon {
    /// Full-colour pixels (tray icons, app icons).
    Image(Arc<Pixels>),
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: String,
    pub cmd: u32,
    /// A real keyboard shortcut only (B1 format: "Ctrl+Shift+S").
    pub shortcut: String,
    /// A second, smaller line under the label (status, branch, file name...).
    pub detail: String,
    pub enabled: bool,
    pub mark: Mark,
    pub sep: bool,
    /// A section header: small, secondary, never focusable.
    pub header: bool,
    /// Free payload (e.g. the HWND a window-list entry stands for).
    pub data: isize,
    /// One level of submenu (rule 26). A row with a submenu stays enabled.
    pub sub: Vec<MenuItem>,
    /// Shown instead while Alt is held (rule 30).
    pub alt: Option<Box<MenuItem>>,
    pub icon: Option<MenuIcon>,
    /// This row is a search field (its `label` is the typed text); see `MenuItem::search_field`.
    pub search: Option<Arc<Search>>,
}

/// What a search field row searches, and what the menu shows while nothing is typed.
pub struct Search {
    /// Every item that can be found (with where it lives as its `detail`).
    pub pool: Vec<MenuItem>,
    /// The rows under the field while the query is empty.
    pub rest: Vec<MenuItem>,
}

/// Most results shown under a search field.
const SEARCH_MAX: usize = 12;

impl MenuItem {
    pub fn new(label: impl Into<String>, cmd: u32) -> MenuItem {
        MenuItem {
            label: label.into(),
            cmd,
            shortcut: String::new(),
            detail: String::new(),
            enabled: true,
            mark: Mark::None,
            sep: false,
            header: false,
            data: 0,
            sub: Vec::new(),
            alt: None,
            icon: None,
            search: None,
        }
    }
    /// A search field as the first row of a menu (macOS Help menu): typing shows the items of
    /// `pool` that match; with nothing typed the menu shows `rest` under the field.
    pub fn search_field(pool: Vec<MenuItem>, rest: Vec<MenuItem>) -> MenuItem {
        MenuItem { search: Some(Arc::new(Search { pool, rest })), enabled: false, ..MenuItem::new("", 0) }
    }
    pub fn sep() -> MenuItem {
        MenuItem { sep: true, enabled: false, ..MenuItem::new("", 0) }
    }
    pub fn header(label: impl Into<String>) -> MenuItem {
        MenuItem { header: true, enabled: false, ..MenuItem::new(label, 0) }
    }
    /// A row that opens a submenu.
    pub fn submenu(label: impl Into<String>, items: Vec<MenuItem>) -> MenuItem {
        MenuItem { sub: items, ..MenuItem::new(label, 0) }
    }
    /// Greyed out: drawn dimmed, skipped by the keyboard, never activated.
    pub fn enabled(mut self, e: bool) -> MenuItem {
        self.enabled = e;
        self
    }
    pub fn data(mut self, d: isize) -> MenuItem {
        self.data = d;
        self
    }
    pub fn key(mut self, k: &str) -> MenuItem {
        self.shortcut = k.into();
        self
    }
    pub fn detail(mut self, d: impl Into<String>) -> MenuItem {
        self.detail = d.into();
        self
    }
    pub fn checked(mut self, c: bool) -> MenuItem {
        self.mark = if c { Mark::Check } else { Mark::None };
        self
    }
    pub fn mark(mut self, m: Mark) -> MenuItem {
        self.mark = m;
        self
    }
    pub fn icon(mut self, i: MenuIcon) -> MenuItem {
        self.icon = Some(i);
        self
    }
    /// The item shown while Alt is held.
    pub fn alt(mut self, a: MenuItem) -> MenuItem {
        self.alt = Some(Box::new(a));
        self
    }
    pub fn has_sub(&self) -> bool {
        !self.sub.is_empty()
    }
    /// Can this row be activated or entered (by mouse or keyboard)?
    pub fn actionable(&self) -> bool {
        !self.sep && !self.header && self.search.is_none() && (self.enabled || self.has_sub())
    }
}

/// The rows of a menu whose first row is a search field: the field, then the matches for its
/// text (or its `rest` while it is empty). Other menus come back unchanged.
pub fn expand_search(items: Vec<MenuItem>) -> Vec<MenuItem> {
    let Some(field) = items.first().filter(|f| f.search.is_some()).cloned() else { return items };
    let Some(data) = field.search.clone() else { return items };
    let q = field.label.trim().to_lowercase();
    let mut out = vec![field];
    if q.is_empty() {
        out.extend(data.rest.iter().cloned());
        return out;
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    let mut hits: Vec<(u8, &MenuItem)> = data
        .pool
        .iter()
        .filter_map(|it| {
            let l = it.label.to_lowercase();
            if !words.iter().all(|w| l.contains(w)) {
                return None;
            }
            // Label starts with the query, then one of its words does, then anywhere.
            let rank = if l.starts_with(&q) {
                0
            } else if l.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(words[0])) {
                1
            } else {
                2
            };
            Some((rank, it))
        })
        .collect();
    hits.sort_by_key(|(r, _)| *r);
    if hits.is_empty() {
        out.push(MenuItem::new("No Results", 0).enabled(false));
    } else {
        out.push(MenuItem::sep());
        out.extend(hits.into_iter().take(SEARCH_MAX).map(|(_, it)| it.clone()));
    }
    out
}

/// What the app should do after a menu event.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuEvent {
    None,
    /// Run this command (after the selection blink). `secondary` = chosen with the right
    /// button (tray rows: the icon's own menu).
    Pick { cmd: u32, data: isize, secondary: bool },
    /// Close the menu (Esc, click outside) and give focus back.
    Close,
    /// ←/→ on a menu bar menu: open the neighbouring title.
    Switch(i32),
}

const FADE_IN: f32 = 0.09;
/// Switching between the menu bar's menus and status panels: the new one fades in this fast,
/// every time (menus and panels alike).
pub const SWITCH_FADE: f32 = 0.09;
const FADE_OUT: f32 = 0.16;
const BLINK_MS: u128 = 55;

/// One list of items in its own glass window (the root menu or its submenu).
pub struct Popup {
    pub bg: HWND,
    pub fg: HWND,
    pub host: GlassHost,
    surf: Surface,
    pub items: Vec<MenuItem>,
    pub open: bool,
    /// Visible on screen (also while fading out after `open` went false).
    shown: bool,
    sx: i32,
    sy: i32,
    margin: f32,
    mw: f32,
    /// Visible height of the glass.
    mh: f32,
    /// Height of all rows (> mh - 2 pad when the menu scrolls).
    content_h: f32,
    scroll: f32,
    s: f32,
    rows: Vec<(f32, f32)>,
    pub hover: Option<usize>,
    /// The row's highlight is off for the selection blink.
    blink_off: bool,
    /// Alt is held: alternates replace their items.
    alt: bool,
    label_x: f32,
    key_col: f32,
    fmt: IDWriteTextFormat,
    fmt_key: IDWriteTextFormat,
    fmt_small: IDWriteTextFormat,
    fmt_header: IDWriteTextFormat,
    anim: Anim,
    /// Pouring out of the Dock or flowing back (then instead of `anim`'s fade), and from where the
    /// next `show` does it (`Menu::pour_from`).
    pour: Option<Run>,
    source: Option<Source>,
    tracking: bool,
    bitmaps: Vec<Option<ID2D1Bitmap>>,
}

impl Popup {
    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> windows::core::Result<Popup> {
        Ok(Popup {
            bg: host.hwnd,
            fg,
            host,
            surf: Surface::new(g, 1, 1)?,
            items: Vec::new(),
            open: false,
            shown: false,
            sx: 0,
            sy: 0,
            margin: 0.0,
            mw: 0.0,
            mh: 0.0,
            content_h: 0.0,
            scroll: 0.0,
            s: 1.0,
            rows: Vec::new(),
            hover: None,
            blink_off: false,
            alt: false,
            label_x: 22.0,
            key_col: 0.0,
            fmt: g.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_key: g.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_small: g.text_format(11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            fmt_header: g.text_format(11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            anim: Anim::None,
            pour: None,
            source: None,
            tracking: false,
            bitmaps: Vec::new(),
        })
    }

    /// The item as shown right now (its alternate while Alt is held).
    pub fn shown_item(&self, i: usize) -> Option<&MenuItem> {
        let it = self.items.get(i)?;
        Some(match (&it.alt, self.alt) {
            (Some(a), true) => a,
            _ => it,
        })
    }

    fn arrows(&self) -> bool {
        self.content_h > self.mh + 0.5
    }

    fn arrow_h(&self) -> f32 {
        (18.0 * self.s).round()
    }

    fn max_scroll(&self) -> f32 {
        (self.content_h - self.mh).max(0.0)
    }

    /// Lay the items out and place the window. `x`, `top` = the glass's top-left corner
    /// (already decided by the caller); returns the glass size.
    fn layout(&mut self, g: &Gfx, items: Vec<MenuItem>, mon: RECT, s: f32) -> (f32, f32) {
        self.items = items;
        self.s = s;
        self.hover = None;
        self.scroll = 0.0;
        self.blink_off = false;
        if let Ok(f) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL) {
            self.fmt = f;
        }
        if let Ok(f) = g.text_format(13.0 * s, DWRITE_FONT_WEIGHT_NORMAL) {
            self.fmt_key = f;
        }
        if let Ok(f) = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL) {
            self.fmt_small = f;
        }
        if let Ok(f) = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD) {
            self.fmt_header = f;
        }
        let pad = 5.0 * s;
        let row_h = (24.0 * s).round();
        let detail_h = (36.0 * s).round();
        let head_h = (22.0 * s).round();
        let sep_h = (11.0 * s).round();
        let search_h = (32.0 * s).round();
        // Long labels (window titles, file names) end in "…" instead of pushing the menu off the
        // screen (HIG: truncate with an ellipsis, never clip).
        let max_label = ((mon.right - mon.left) as f32 * 0.45).min(460.0 * s);
        let fit = |g: &Gfx, f: &IDWriteTextFormat, it: &mut MenuItem| {
            // (A search field's label is the typed query: never shortened, the field clips it.)
            if !it.sep && it.search.is_none() {
                it.label = fit_text(g, f, &it.label, max_label);
                if !it.detail.is_empty() {
                    it.detail = fit_text(g, &self.fmt_small, &it.detail, max_label);
                }
            }
        };
        let fmt = self.fmt.clone();
        let mut items = std::mem::take(&mut self.items);
        for it in &mut items {
            fit(g, &fmt, it);
            if let Some(a) = &mut it.alt {
                fit(g, &fmt, a);
            }
        }
        self.items = items;
        let icons = self.items.iter().any(|it| it.icon.is_some());
        self.label_x = (22.0 + if icons { 24.0 } else { 0.0 }) * s;
        // Shortcut column: modifiers right-aligned, the key itself left-aligned in its own
        // column, so "Ctrl+" lines up down the menu (B1).
        let mut key_w: f32 = 0.0;
        let mut mod_w: f32 = 0.0;
        let mut label_w: f32 = 0.0;
        let mut chevron = false;
        let mut y = pad;
        self.rows.clear();
        for it in &self.items {
            let h = if it.sep {
                sep_h
            } else if it.search.is_some() {
                search_h
            } else if it.header {
                head_h
            } else if it.detail.is_empty() && it.alt.as_ref().map(|a| a.detail.is_empty()).unwrap_or(true) {
                row_h
            } else {
                detail_h
            };
            self.rows.push((y, y + h));
            y += h;
            if it.sep || it.search.is_some() {
                continue;
            }
            for v in std::iter::once(it).chain(it.alt.as_deref()) {
                let f = if v.header { &self.fmt_header } else { &self.fmt };
                label_w = label_w.max(g.measure(f, &v.label)).max(g.measure(&self.fmt_small, &v.detail));
                if !v.shortcut.is_empty() {
                    let (m, k) = split_shortcut(&v.shortcut);
                    mod_w = mod_w.max(g.measure(&self.fmt_key, m));
                    key_w = key_w.max(g.measure(&self.fmt_key, k));
                }
            }
            chevron |= it.has_sub();
        }
        self.key_col = key_w;
        let keys = if key_w > 0.0 { mod_w + key_w + 28.0 * s } else { 0.0 };
        let right = if chevron { 26.0 * s } else { 16.0 * s };
        // A search field wants room to type (and keeps its width while results come and go).
        let min_w = if self.items.iter().any(|i| i.search.is_some()) { 320.0 } else { 200.0 };
        self.mw = (self.label_x + label_w + keys + right).max(min_w * s).ceil();
        self.content_h = (y + pad).ceil();
        // Never taller than the screen: the rest scrolls (rule 27).
        let max_h = ((mon.bottom - mon.top) as f32 - 16.0 * s).max(120.0 * s);
        self.mh = self.content_h.min(max_h).floor();
        self.margin = (26.0 * s).ceil();
        self.bitmaps.clear();
        (self.mw, self.mh)
    }

    /// Put the laid-out glass at (x, top) and show it. `fade` = fade in even though it is open
    /// (it replaces another menu of the bar).
    fn place_and_show(&mut self, g: &Gfx, pal: &Palette, x: f32, top: f32, activate: bool, fade: bool) {
        let sw = (self.mw + self.margin * 2.0) as i32;
        let sh = (self.mh + self.margin * 2.0) as i32;
        let _ = self.surf.resize(sw, sh);
        // Round the glass position to whole pixels so the blur and the glass edge line up.
        let (bx, by) = (x.round() as i32, top.round() as i32);
        self.sx = bx - self.margin as i32;
        self.sy = by - self.margin as i32;
        self.host.place(bx, by, self.mw as i32, self.mh as i32, MENU_RADIUS * self.s, true);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, sw, sh, SWP_NOACTIVATE);
            set_click_through(self.fg, false);
        }
        // Fade in when the menu appears, and when it replaces another menu of the bar (sliding
        // along the titles): every menu comes in the same way.
        let to = RECT { left: bx, top: by, right: bx + self.mw as i32, bottom: by + self.mh as i32 };
        let source = self.source.take();
        if !self.open || fade {
            self.anim = Anim::In(Instant::now());
            let last = self.pour.take();
            self.pour = source.filter(|_| self.host.is_liquid()).and_then(|s| Run::open(s, to, MENU_RADIUS * self.s, last));
            match &self.pour {
                // Out of the Dock: the glass is solid from the start and grows (`ui::pour`).
                Some(p) => {
                    let st = p.step();
                    self.host.pour(Some(p.shape(st.at, 1.0 - st.solid)), true);
                    self.host.set_opacity(1.0);
                }
                None => {
                    self.host.pour(None, false);
                    self.host.set_opacity(0.0);
                }
            }
        } else if let Some(p) = &mut self.pour {
            if !p.aim(to) {
                self.pour_end();
            }
        } else if matches!(self.anim, Anim::Out(_)) {
            self.anim = Anim::None;
            self.host.set_opacity(1.0);
        }
        self.render(g, pal);
        unsafe {
            let before = GetForegroundWindow();
            let _ = ShowWindow(self.bg, SW_SHOWNOACTIVATE);
            if activate {
                let _ = ShowWindow(self.fg, SW_SHOW);
                let ok = SetForegroundWindow(self.fg).as_bool() && GetForegroundWindow() == self.fg;
                let _ = SetFocus(Some(self.fg));
                if ok {
                    WATCH.stop(self.fg);
                } else if !self.open || !WATCH.watching_focus() {
                    // No focus -> no WA_INACTIVE will ever close us: watch clicks / focus changes.
                    WATCH.start(self.fg, Some(before), Some(watch_proc));
                }
            } else {
                let _ = ShowWindow(self.fg, SW_SHOWNOACTIVATE);
            }
        }
        self.open = true;
        self.shown = true;
    }

    /// Draw at (x, top) into the surface only (no window shown) and save it as a PNG.
    #[cfg(aroot_dev)]
    fn snapshot(&mut self, g: &Gfx, pal: &Palette, x: f32, top: f32, path: &std::path::Path) -> (i32, i32) {
        let sw = (self.mw + self.margin * 2.0) as i32;
        let sh = (self.mh + self.margin * 2.0) as i32;
        let _ = self.surf.resize(sw, sh);
        self.sx = x.round() as i32 - self.margin as i32;
        self.sy = top.round() as i32 - self.margin as i32;
        self.anim = Anim::None;
        // Renders into the DIB; the (hidden) window isn't shown.
        let was = self.shown;
        self.render(g, pal);
        if !was {
            unsafe {
                let _ = ShowWindow(self.fg, SW_HIDE);
            }
        }
        if let Err(e) = self.surf.save_png(path) {
            crate::util::log(&format!("menu snapshot failed: {e}"));
        }
        (self.sx, self.sy)
    }

    /// Hide at once (game mode, display change, replaced by another menu).
    pub fn hide(&mut self) {
        if !self.shown && !self.open {
            return;
        }
        self.open = false;
        self.shown = false;
        self.anim = Anim::None;
        self.pour = None;
        self.host.pour(None, false);
        self.hover = None;
        self.tracking = false;
        unsafe {
            WATCH.stop(self.fg);
            let _ = KillTimer(Some(self.fg), TIMER_SCROLL);
            let _ = ShowWindow(self.fg, SW_HIDE);
            let _ = ShowWindow(self.bg, SW_HIDE);
        }
        // A hidden menu must not keep its glass live (Liquid renders every host with opacity
        // above 0) nor its pixels (the next show resizes before drawing).
        self.host.set_opacity(0.0);
        self.surf.release();
    }

    /// Fade out (clicks already go through to what is underneath).
    fn fade_out(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.tracking = false;
        unsafe {
            WATCH.stop(self.fg);
            let _ = KillTimer(Some(self.fg), TIMER_SCROLL);
            set_click_through(self.fg, true);
        }
        // (Still fading in, for want of a Dock to pour out of: it fades out as well.)
        let whole = self.alpha() >= 1.0;
        self.anim = Anim::Out(Instant::now());
        // Back into the Dock it came from, from wherever it is.
        let source = self.source.take().filter(|_| self.host.is_liquid());
        let (to, r) = (self.glass_screen(), MENU_RADIUS * self.s);
        let was = self.pour.take();
        self.pour = source.and_then(|s| was.map(|p| p.back(s)).or_else(|| Run::close(s, to, r).filter(|_| whole)));
        if was.is_some() && self.pour.is_none() {
            self.host.pour(None, true);
        }
    }

    /// Pouring right now: where everything is (the glass between it and the Dock follows).
    pub fn pouring(&self) -> Option<&Run> {
        self.pour.as_ref()
    }

    /// The pour ends here: in its place, or gone. (The Dock slides away, or its glass is not liquid
    /// any more.)
    pub fn pour_end(&mut self) {
        let Some(p) = self.pour.take() else { return };
        self.anim = Anim::None;
        if p.closing() {
            self.hide();
        } else {
            self.host.pour(None, true);
            fade::apply(&self.host, self.fg, 1.0);
        }
    }

    /// One fade step. true = still running.
    fn fade_step(&mut self) -> bool {
        if let Some(p) = &self.pour {
            let st = p.step();
            if !st.running || !self.host.is_liquid() {
                self.pour_end();
                return false;
            }
            self.host.pour(Some(p.shape(st.at, 1.0 - st.solid)), true);
            Surface::set_alpha(self.fg, (st.solid * 255.0) as u8);
            return true;
        }
        if self.anim == Anim::None {
            return false;
        }
        let (a, running) = self.anim.alpha(FADE_IN, FADE_OUT);
        if !running {
            if matches!(self.anim, Anim::Out(_)) {
                self.anim = Anim::None;
                self.hide();
                return false;
            }
            self.anim = Anim::None;
        }
        // Same pixels, only the opacity changes: no full DIB copy per frame.
        fade::apply(&self.host, self.fg, a);
        running
    }

    fn alpha(&self) -> f32 {
        if let Some(p) = &self.pour {
            return p.step().solid;
        }
        self.anim.alpha(FADE_IN, FADE_OUT).0
    }

    // ---- geometry (screen coordinates)

    fn glass_screen(&self) -> RECT {
        let (x, y) = (self.sx + self.margin as i32, self.sy + self.margin as i32);
        RECT { left: x, top: y, right: x + self.mw as i32, bottom: y + self.mh as i32 }
    }

    pub fn contains(&self, p: POINT) -> bool {
        let r = self.glass_screen();
        self.open && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
    }

    /// Which scroll arrow the point is on: -1 = up, 1 = down.
    fn arrow_at(&self, p: POINT) -> i32 {
        if !self.arrows() || !self.contains(p) {
            return 0;
        }
        let r = self.glass_screen();
        let ah = self.arrow_h() as i32;
        if p.y < r.top + ah && self.scroll > 0.0 {
            -1
        } else if p.y >= r.bottom - ah && self.scroll < self.max_scroll() {
            1
        } else {
            0
        }
    }

    /// The row under a screen point (actionable rows only, not under a scroll arrow).
    pub fn hit(&self, p: POINT) -> Option<usize> {
        if !self.contains(p) || self.arrow_at(p) != 0 {
            return None;
        }
        let y = (p.y - self.glass_screen().top) as f32 + self.scroll;
        self.rows.iter().position(|(a, b)| y >= *a && y < *b).filter(|&i| self.actionable(i))
    }

    /// Screen y-range of row `i` (as currently scrolled).
    fn row_screen(&self, i: usize) -> (i32, i32) {
        let top = self.glass_screen().top as f32 - self.scroll;
        let (a, b) = self.rows.get(i).copied().unwrap_or((0.0, 0.0));
        ((top + a) as i32, (top + b) as i32)
    }

    pub fn actionable(&self, i: usize) -> bool {
        self.items.get(i).map(|it| it.actionable()).unwrap_or(false)
    }

    fn first_actionable(&self, from_end: bool) -> Option<usize> {
        let n = self.items.len();
        let mut idx: Box<dyn Iterator<Item = usize>> = if from_end { Box::new((0..n).rev()) } else { Box::new(0..n) };
        idx.find(|&i| self.actionable(i))
    }

    pub fn move_hover(&mut self, dir: i32) {
        let n = self.items.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = self.hover.map(|h| h as i32).unwrap_or(if dir > 0 { -1 } else { n });
        for _ in 0..n {
            i = (i + dir).rem_euclid(n);
            if self.actionable(i as usize) {
                self.hover = Some(i as usize);
                break;
            }
        }
        self.scroll_into_view();
    }

    /// Page Up / Page Down: about a screenful of rows.
    fn page(&mut self, dir: i32) {
        let per = ((self.mh / (24.0 * self.s)) as i32 - 1).max(1);
        let n = self.items.len() as i32;
        if n == 0 {
            return;
        }
        let mut i = self.hover.map(|h| h as i32).unwrap_or(if dir > 0 { 0 } else { n - 1 });
        i = (i + dir * per).clamp(0, n - 1);
        // Nearest actionable row in the paging direction, else backwards.
        let pick = (0..n)
            .map(|k| i + dir * k)
            .chain((0..n).map(|k| i - dir * k))
            .find(|&j| (0..n).contains(&j) && self.actionable(j as usize));
        if let Some(j) = pick {
            self.hover = Some(j as usize);
        }
        self.scroll_into_view();
    }

    fn scroll_into_view(&mut self) {
        let Some(i) = self.hover else { return };
        if !self.arrows() {
            return;
        }
        let ah = self.arrow_h();
        let (a, b) = self.rows[i];
        if a - self.scroll < ah {
            self.scroll = (a - ah).max(0.0);
        } else if b - self.scroll > self.mh - ah {
            self.scroll = (b - self.mh + ah).min(self.max_scroll());
        }
    }

    fn scroll_by(&mut self, d: f32) -> bool {
        let n = (self.scroll + d).clamp(0.0, self.max_scroll());
        let changed = (n - self.scroll).abs() > 0.1;
        self.scroll = n;
        changed
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        let s = self.s;
        let (mx, my) = (self.margin, self.margin);
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        if self.bitmaps.len() != self.items.len() {
            self.bitmaps = self
                .items
                .iter()
                .map(|it| match &it.icon {
                    Some(MenuIcon::Image(px)) => crate::ui::icons::to_bitmap(&rt, px),
                    _ => None,
                })
                .collect();
        }
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw_glass(g, &rt, rf(mx, my, mx + self.mw, my + self.mh), MENU_RADIUS * s, s, pal, pal.text_glass(false), true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            let glyphs = g.icon_format_shared((12.0 * s).round()).ok();
            let chev = g.icon_format_shared((9.0 * s).round()).ok();
            let pad = 5.0 * s;
            // A scroll arrow takes its strip only while there is more that way (like `arrow_at`):
            // at either end the first / last row shows whole instead of under a dead arrow.
            let ah = self.arrow_h();
            let (can_up, can_down) = (self.arrows() && self.scroll > 0.0, self.arrows() && self.scroll < self.max_scroll());
            let (clip_t, clip_b) = (if can_up { ah } else { 0.0 }, if can_down { ah } else { 0.0 });
            rt.PushAxisAlignedClip(&rf(mx, my + clip_t, mx + self.mw, my + self.mh - clip_b), D2D1_ANTIALIAS_MODE_ALIASED);
            let key_x = mx + self.mw - if self.items.iter().any(|i| i.has_sub()) { 26.0 } else { 16.0 } * s;
            for (i, base) in self.items.iter().enumerate() {
                let (a, b) = self.rows[i];
                let (t, bt) = (my + a - self.scroll, my + b - self.scroll);
                if bt < my || t > my + self.mh {
                    continue;
                }
                if base.sep {
                    brush.SetColor(&pal.separator);
                    let y = ((t + bt) / 2.0).round() + 0.5;
                    rt.DrawLine(pt(mx + 12.0 * s, y), pt(mx + self.mw - 12.0 * s, y), &brush, 1.0, None);
                    continue;
                }
                let it = match (&base.alt, self.alt) {
                    (Some(a), true) => a.as_ref(),
                    _ => base,
                };
                if it.search.is_some() {
                    self.draw_search_field(g, pal, &rt, &brush, &glyphs, it, t, bt);
                    continue;
                }
                if it.header {
                    brush.SetColor(&pal.text2);
                    let v: Vec<u16> = it.label.encode_utf16().collect();
                    rt.DrawText(&v, &self.fmt_header, &rf(mx + 14.0 * s, t + 3.0 * s, mx + self.mw - 12.0 * s, bt), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    continue;
                }
                let hot = self.hover == Some(i) && !self.blink_off;
                if hot {
                    brush.SetColor(&pal.accent);
                    // Concentric with the menu (HIG corner concentricity).
                    rt.FillRoundedRectangle(&rr(mx + pad, t, mx + self.mw - pad, bt, crate::ui::radii::MENU_ITEM * s), &brush);
                }
                // HIG label hierarchy: selected = white on the accent, disabled = tertiary.
                let usable = it.enabled || base.has_sub();
                let c = if hot {
                    pal.on_accent
                } else if usable {
                    pal.text
                } else {
                    pal.text3
                };
                let c2 = if hot {
                    with_a(pal.on_accent, 0.8)
                } else if usable {
                    pal.text2
                } else {
                    pal.text3
                };
                let has_detail = !it.detail.is_empty();
                let line_b = if has_detail { t + (bt - t) * 0.58 } else { bt };
                // Leading mark.
                let mark = match it.mark {
                    Mark::None => None,
                    Mark::Check => Some('\u{E73E}'),
                    Mark::Diamond => Some('\u{25C6}'),
                };
                if let (Some(m), Some(f)) = (mark, &glyphs) {
                    brush.SetColor(&c);
                    let v: Vec<u16> = m.encode_utf16(&mut [0; 2]).to_vec();
                    let f = if m == '\u{E73E}' { f.clone() } else { self.fmt_small.clone() };
                    let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                    rt.DrawText(&v, &f, &rf(mx + 5.0 * s, t, mx + 22.0 * s, line_b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    if m != '\u{E73E}' {
                        let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    }
                }
                // Icon.
                let ix = mx + 22.0 * s;
                let isz = 16.0 * s;
                let icy = (t + line_b) / 2.0;
                match &it.icon {
                    Some(MenuIcon::Image(_)) => {
                        if let Some(Some(bmp)) = self.bitmaps.get(i) {
                            let op = if usable { 1.0 } else { 0.45 };
                            rt.DrawBitmap(bmp, Some(&rf(ix, icy - isz / 2.0, ix + isz, icy + isz / 2.0)), op, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        }
                    }
                    None => {}
                }
                brush.SetColor(&c);
                let v: Vec<u16> = it.label.encode_utf16().collect();
                rt.DrawText(&v, &self.fmt, &rf(mx + self.label_x, t, key_x, line_b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                if has_detail {
                    brush.SetColor(&c2);
                    let v: Vec<u16> = it.detail.encode_utf16().collect();
                    rt.DrawText(&v, &self.fmt_small, &rf(mx + self.label_x, line_b - 3.0 * s, key_x, bt - 3.0 * s), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                if !it.shortcut.is_empty() {
                    brush.SetColor(&c2);
                    let (m, k) = split_shortcut(&it.shortcut);
                    let kx = key_x - self.key_col;
                    let _ = self.fmt_key.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
                    let v: Vec<u16> = m.encode_utf16().collect();
                    rt.DrawText(&v, &self.fmt_key, &rf(mx + self.label_x, t, kx, line_b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    let _ = self.fmt_key.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                    let v: Vec<u16> = k.encode_utf16().collect();
                    rt.DrawText(&v, &self.fmt_key, &rf(kx, t, key_x + 2.0 * s, line_b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                if base.has_sub() {
                    if let Some(f) = &chev {
                        brush.SetColor(&if hot { pal.on_accent } else { pal.text2 });
                        let v: Vec<u16> = "\u{E76C}".encode_utf16().collect();
                        rt.DrawText(&v, f, &rf(mx + self.mw - 24.0 * s, t, mx + self.mw - 10.0 * s, line_b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
            }
            rt.PopAxisAlignedClip();
            // Scroll arrows (only when the list is longer than the screen).
            if can_up || can_down {
                if let Some(f) = &chev {
                    brush.SetColor(&pal.text2);
                    for (up, glyph) in [(true, "\u{E70E}"), (false, "\u{E70D}")] {
                        if !(if up { can_up } else { can_down }) {
                            continue;
                        }
                        let (t, b) = if up { (my, my + ah) } else { (my + self.mh - ah, my + self.mh) };
                        let v: Vec<u16> = glyph.encode_utf16().collect();
                        rt.DrawText(&v, f, &rf(mx, t, mx + self.mw, b), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                }
            }
            let _ = rt.EndDraw(None, None);
        }
        let a = self.alpha();
        self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
    }
}

/// `--pour-render`: a menu over nothing as its window shows it, where `Menu::show` would put it above
/// `anchor`: its pixels, their place and the glass's.
#[cfg(aroot_dev)]
pub fn pour_sample(g: &Gfx, pal: &Palette, items: Vec<MenuItem>, anchor: (i32, i32), mon: RECT, s: f32) -> Option<(Vec<u32>, RECT, RECT)> {
    let mut p = Popup::new(g, GlassHost::new(None, HWND::default(), true), HWND::default()).ok()?;
    let (mw, mh) = p.layout(g, items, mon, s);
    let x = clampf(anchor.0 as f32 - mw / 2.0, mon.left as f32 + 6.0 * s, mon.right as f32 - mw - 6.0 * s).round();
    let _ = p.surf.resize((mw + p.margin * 2.0) as i32, (mh + p.margin * 2.0) as i32);
    (p.sx, p.sy) = (x as i32 - p.margin as i32, anchor.1 - mh as i32 - p.margin as i32);
    p.render(g, pal);
    let at = RECT { left: p.sx, top: p.sy, right: p.sx + p.surf.w, bottom: p.sy + p.surf.h };
    Some((p.surf.pixels(), at, p.glass_screen()))
}

impl Popup {
    /// The search field row: a rounded field with a magnifier, the typed text (or a dimmed
    /// "Search") and a caret. The caret doesn't blink: no timer while the menu sits open.
    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_search_field(&self, g: &Gfx, pal: &Palette, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, glyphs: &Option<IDWriteTextFormat>, it: &MenuItem, t: f32, bt: f32) {
        let s = self.s;
        let (l, r) = (self.margin + 8.0 * s, self.margin + self.mw - 8.0 * s);
        let (ft, fb) = (t + 4.0 * s, bt - 3.0 * s);
        let field = rr(l, ft, r, fb, 7.0 * s);
        brush.SetColor(&with_a(pal.text, 0.07));
        rt.FillRoundedRectangle(&field, brush);
        brush.SetColor(&pal.separator);
        rt.DrawRoundedRectangle(&field, brush, 1.0, None);
        if let Some(f) = glyphs {
            brush.SetColor(&pal.text2);
            let v: Vec<u16> = "\u{E721}".encode_utf16().collect();
            rt.DrawText(&v, f, &rf(l + 9.0 * s, ft, l + 27.0 * s, fb), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        let tx = l + 30.0 * s;
        let empty = it.label.is_empty();
        let text = if empty { "Search" } else { it.label.as_str() };
        brush.SetColor(if empty { &pal.text3 } else { &pal.text });
        let v: Vec<u16> = text.encode_utf16().collect();
        // The caret sits just before the placeholder, not on top of its first letter.
        let px = if empty { tx + 3.0 * s } else { tx };
        rt.DrawText(&v, &self.fmt, &rf(px, ft, r - 6.0 * s, fb), brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        let cx = (tx + if empty { 0.0 } else { g.measure(&self.fmt, &it.label) + 1.0 * s }).min(r - 6.0 * s).round() + 0.5;
        brush.SetColor(&pal.accent);
        rt.DrawLine(pt(cx, ft + 7.0 * s), pt(cx, fb - 7.0 * s), brush, (1.2 * s).max(1.0), None);
    }
}

/// "Ctrl+Shift+S" -> ("Ctrl+Shift+", "S"); "F11" -> ("", "F11"); "Ctrl+=" -> ("Ctrl+", "=").
fn split_shortcut(s: &str) -> (&str, &str) {
    let body = s.strip_suffix('+').map(|_| &s[..s.len() - 1]).unwrap_or(s);
    match body.rfind('+') {
        Some(i) if i + 1 < s.len() => (&s[..=i], &s[i + 1..]),
        _ => ("", s),
    }
}

pub(crate) unsafe fn set_click_through(h: HWND, on: bool) {
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    let want = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
    if want != ex {
        SetWindowLongPtrW(h, GWL_EXSTYLE, want as isize);
    }
}

/// Which window a mouse message came from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Root,
    Sub,
}

/// The menu system: a root list plus one submenu level, with keyboard, Alt alternates,
/// type-select, scrolling and the macOS open/choose/close animation.
pub struct Menu {
    pub root: Popup,
    pub sub: Popup,
    /// Root row whose submenu is open.
    sub_of: Option<usize>,
    /// The keyboard works in the submenu.
    kbd_sub: bool,
    /// Last pointer position (screen) and where it was when the safe-triangle grace started.
    last_pt: POINT,
    typed: String,
    typed_at: Option<Instant>,
    /// Selection blink: (start, in submenu, row).
    blink: Option<(Instant, bool, usize, bool, u32, isize)>,
    /// Anchor info of the root (for repositioning nothing; kept for submenu flipping).
    mon: RECT,
    /// Scroll direction while the pointer rests on an arrow: (which, dir).
    scrolling: Option<(Which, i32)>,
    /// Show without taking the focus (`aroot --menu ... --peek`: look without disturbing).
    pub peek: bool,
    /// Moves the menu off the screen (`aroot --menu-test`: real click handling, nothing visible).
    pub offset_x: i32,
    /// The next `show` replaces another menu or panel of the bar: it fades in like a fresh one.
    pub switching: bool,
}

/// Windows' text size for a menu on display `mon` (a menu taller than the display scrolls, a long
/// label is cut: only so far that a wide menu and about 15 rows still fit).
fn menu_zoom(s: f32, mon: &RECT) -> f32 {
    textsize::zoom(s, textsize::size(mon), (500.0, 360.0))
}

impl Menu {
    pub fn new(root: Popup, sub: Popup) -> Menu {
        Menu {
            root,
            sub,
            sub_of: None,
            kbd_sub: false,
            last_pt: POINT::default(),
            typed: String::new(),
            typed_at: None,
            blink: None,
            mon: RECT::default(),
            scrolling: None,
            peek: false,
            offset_x: 0,
            switching: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.root.open
    }

    /// The next `show` pours out of the Dock, the next `close` flows back into it (`ui::pour`). None =
    /// they fade.
    pub fn pour_from(&mut self, s: Option<Source>) {
        self.root.source = s;
    }

    #[cfg(aroot_dev)]
    /// `aroot --menu ... --shot`: render the menu (and the submenu of `sub_row`) to PNGs in
    /// `dir` plus `layout.txt` with their screen positions, without showing anything.
    #[allow(clippy::too_many_arguments)]
    pub fn snapshot(&mut self, g: &Gfx, pal: &Palette, items: Vec<MenuItem>, anchor: (i32, i32), up: bool, center: bool, mon: RECT, s: f32, sub_row: Option<usize>, alt: bool, dir: &std::path::Path) {
        if self.root.open {
            return;
        }
        let _ = std::fs::create_dir_all(dir);
        self.root.alt = alt;
        self.sub.alt = alt;
        let searching = items.first().is_some_and(|f| f.search.is_some() && !f.label.is_empty());
        let s = s * menu_zoom(s, &mon);
        let (mw, mh) = self.root.layout(g, expand_search(items), mon, s);
        let x = if center { anchor.0 as f32 - mw / 2.0 } else { anchor.0 as f32 };
        let top = if up { anchor.1 as f32 - mh } else { anchor.1 as f32 };
        let x = clampf(x, mon.left as f32 + 6.0 * s, mon.right as f32 - mw - 6.0 * s);
        let top = clampf(top, mon.top as f32 + 4.0 * s, mon.bottom as f32 - mh - 4.0 * s);
        self.root.hover = if searching { self.root.first_actionable(false) } else { sub_row };
        let (rx, ry) = self.root.snapshot(g, pal, x, top, &dir.join("root.png"));
        let mut layout = format!("root {rx} {ry}
");
        if let Some(row) = sub_row.filter(|&r| self.root.items.get(r).is_some_and(|it| it.has_sub())) {
            let items = self.root.items[row].sub.clone();
            let (smw, smh) = self.sub.layout(g, items, mon, s);
            let (rt, _) = (ry + self.root.margin as i32 + self.root.rows[row].0 as i32, 0);
            let mut sx = x + mw - 4.0 * s;
            if sx + smw > mon.right as f32 - 4.0 * s {
                sx = x - smw + 4.0 * s;
            }
            let stop = clampf(rt as f32 - 5.0 * s, mon.top as f32 + 4.0 * s, mon.bottom as f32 - smh - 4.0 * s);
            self.sub.hover = self.sub.first_actionable(false);
            let (sx2, sy2) = self.sub.snapshot(g, pal, sx, stop, &dir.join("sub.png"));
            layout.push_str(&format!("sub {sx2} {sy2}
"));
        } else {
            let _ = std::fs::remove_file(dir.join("sub.png"));
        }
        let _ = std::fs::write(dir.join("layout.txt"), layout);
        self.root.hover = None;
        self.sub.hover = None;
        self.root.alt = false;
        self.sub.alt = false;
    }

    /// Open the submenu of root row `row` with keyboard focus in it (`aroot --menu`, tests).
    #[cfg(aroot_dev)]
    pub fn open_sub_at(&mut self, g: &Gfx, pal: &Palette, row: usize) {
        if self.root.items.get(row).is_some_and(|it| it.has_sub()) {
            self.root.hover = Some(row);
            self.root.render(g, pal);
            self.open_sub(g, pal, row, true);
        }
    }

    /// Show a menu. `anchor` = screen point; `up` = above the anchor (dock); `center` = centered
    /// on the anchor. `label_align` = shift left so the labels line up with a bar title's text.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, items: Vec<MenuItem>, anchor: (i32, i32), up: bool, center: bool, mon: RECT, s: f32) {
        self.close_sub();
        self.blink = None;
        self.kbd_sub = false;
        self.typed.clear();
        self.mon = mon;
        self.scrolling = None;
        // Alt already held when the menu opens (e.g. Alt+click): show the alternates at once.
        let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0;
        self.root.alt = alt;
        self.sub.alt = alt;
        // An empty menu (an app's separators-only popup, a menu title without items) shows a
        // disabled "No Items" row, as macOS does, instead of an empty glass.
        let items = if items.iter().all(|i| i.sep) { vec![MenuItem::new("No Items", 0).enabled(false)] } else { items };
        // Windows' text size: the menu grows as a whole (submenus and searches take this scale
        // from the root).
        let s = s * menu_zoom(s, &mon);
        let (mw, mh) = self.root.layout(g, expand_search(items), mon, s);
        let x = if center { anchor.0 as f32 - mw / 2.0 } else { anchor.0 as f32 };
        let top = if up { anchor.1 as f32 - mh } else { anchor.1 as f32 };
        let x = clampf(x, mon.left as f32 + 6.0 * s, mon.right as f32 - mw - 6.0 * s);
        let top = clampf(top, mon.top as f32 + 4.0 * s, mon.bottom as f32 - mh - 4.0 * s);
        let fade = std::mem::take(&mut self.switching);
        self.root.place_and_show(g, pal, x + self.offset_x as f32, top, !self.peek, fade);
    }

    /// The root menu starts with a search field (and the keyboard isn't in a submenu).
    fn search_active(&self) -> bool {
        !(self.kbd_sub && self.sub.open) && self.root.items.first().is_some_and(|f| f.search.is_some())
    }

    /// The search text changed: rebuild the rows under the field in place (same top-left
    /// corner, no fade), with the first result highlighted so Return runs it.
    fn set_query(&mut self, g: &Gfx, pal: &Palette, q: String) {
        let Some(mut field) = self.root.items.first().cloned() else { return };
        field.label = q;
        let searching = !field.label.is_empty();
        self.close_sub();
        let (x, top) = (self.root.sx as f32 + self.root.margin, self.root.sy as f32 + self.root.margin);
        let s = self.root.s;
        self.root.layout(g, expand_search(vec![field]), self.mon, s);
        self.root.hover = if searching { self.root.first_actionable(false) } else { None };
        self.root.place_and_show(g, pal, x, top, false, false);
    }

    /// Client coordinates of the middle of row `row` in the root or submenu window (tests).
    #[cfg(aroot_dev)]
    pub fn row_center(&self, which: Which, row: usize) -> Option<(f32, f32)> {
        let p = if which == Which::Root { &self.root } else { &self.sub };
        let (a, b) = *p.rows.get(row)?;
        Some((p.margin + p.mw / 2.0, p.margin + (a + b) / 2.0 - p.scroll))
    }

    /// Labels of the shown rows (tests).
    #[cfg(aroot_dev)]
    pub fn labels(&self, which: Which) -> Vec<String> {
        let p = if which == Which::Root { &self.root } else { &self.sub };
        (0..p.items.len()).map(|i| p.shown_item(i).map(|it| it.label.clone()).unwrap_or_default()).collect()
    }

    /// How far in the root menu's labels start, less the 5 DIP the caller takes off itself (for
    /// lining them up with a menu bar title before showing; those menus are on the primary
    /// display). With a larger text size the whole inset grows, the caller's part included.
    pub fn label_inset(&self, s: f32) -> f32 {
        let z = menu_zoom(s, &textsize::monitor_at(POINT { x: 0, y: 0 }));
        22.0 * s + 27.0 * s * (z - 1.0)
    }

    /// The icon of root row `row` came after the menu opened (render the root afterwards).
    pub fn set_icon(&mut self, row: usize, px: Arc<crate::ui::icons::Pixels>) -> bool {
        let Some(it) = self.root.items.get_mut(row) else { return false };
        if let Some(b) = self.root.bitmaps.get_mut(row) {
            *b = crate::ui::icons::to_bitmap(&self.root.surf.rt, &px);
        }
        it.icon = Some(MenuIcon::Image(px));
        true
    }

    /// Hide everything at once (game mode, display change).
    pub fn hide_now(&mut self) {
        self.blink = None;
        self.sub_of = None;
        self.kbd_sub = false;
        self.sub.hide();
        self.root.hide();
    }

    /// The user closed the menu (choice made, Esc, click elsewhere): fade out.
    pub fn close(&mut self) {
        self.blink = None;
        self.sub_of = None;
        self.kbd_sub = false;
        self.scrolling = None;
        self.root.fade_out();
        self.sub.fade_out();
    }

    fn close_sub(&mut self) {
        self.sub_of = None;
        self.kbd_sub = false;
        self.sub.hide();
        unsafe {
            let _ = KillTimer(Some(self.root.fg), TIMER_SUB);
        }
    }

    fn open_sub(&mut self, g: &Gfx, pal: &Palette, row: usize, kbd: bool) {
        if self.sub_of == Some(row) && self.sub.open {
            if kbd {
                self.kbd_sub = true;
                self.sub.hover = self.sub.first_actionable(false);
                self.sub.render(g, pal);
            }
            return;
        }
        let Some(items) = self.root.items.get(row).map(|it| it.sub.clone()) else { return };
        if items.is_empty() {
            return;
        }
        self.sub.hide();
        let s = self.root.s;
        let (mw, mh) = self.sub.layout(g, items, self.mon, s);
        let r = self.root.glass_screen();
        let (rt, _) = self.root.row_screen(row);
        // Beside the parent row, its first item level with the row; flips left at the edge.
        let overlap = 4.0 * s;
        let mut x = r.right as f32 - overlap;
        if x + mw > self.mon.right as f32 - 4.0 * s {
            x = r.left as f32 - mw + overlap;
        }
        // Neither side has room (a wide submenu on a narrow screen): stay on the screen.
        let x = clampf(x, self.mon.left as f32 + 4.0 * s, self.mon.right as f32 - mw - 4.0 * s);
        let top = clampf(rt as f32 - 5.0 * s, self.mon.top as f32 + 4.0 * s, self.mon.bottom as f32 - mh - 4.0 * s);
        self.sub.alt = self.root.alt;
        self.sub.place_and_show(g, pal, x, top, false, false);
        self.sub_of = Some(row);
        self.kbd_sub = kbd;
        if kbd {
            self.sub.hover = self.sub.first_actionable(false);
            self.sub.render(g, pal);
        }
    }

    /// Is the pointer heading from `from` toward the open submenu (inside the triangle between
    /// the last point and the submenu's near edge)?
    fn toward_sub(&self, from: POINT, to: POINT) -> bool {
        if !self.sub.open {
            return false;
        }
        let r = self.sub.glass_screen();
        let right = r.left >= self.root.glass_screen().left;
        let edge_x = if right { r.left } else { r.right };
        let (ax, ay) = (from.x as f32, from.y as f32);
        let dx = (edge_x - from.x) as f32;
        if dx.abs() < 1.0 {
            return true;
        }
        let mx = (to.x - from.x) as f32;
        if mx * dx <= 0.0 {
            return false;
        }
        // Slopes to the submenu's top and bottom corners vs the pointer's own slope.
        let st = (r.top as f32 - 8.0 - ay) / dx.abs();
        let sb = (r.bottom as f32 + 8.0 - ay) / dx.abs();
        let sm = (to.y as f32 - ay) / mx.abs();
        let _ = ax;
        sm >= st && sm <= sb
    }

    /// Pointer moved/clicked over the root (`Which::Root`) or submenu window. `x`, `y` = client
    /// coordinates of that window.
    pub fn on_mouse(&mut self, g: &Gfx, pal: &Palette, which: Which, msg: u32, x: f32, y: f32) -> MenuEvent {
        if !self.root.open || self.blink.is_some() {
            return MenuEvent::None;
        }
        let (ox, oy) = match which {
            Which::Root => (self.root.sx, self.root.sy),
            Which::Sub => (self.sub.sx, self.sub.sy),
        };
        let p = POINT { x: ox + x as i32, y: oy + y as i32 };
        use crate::ui::widgets::WM_MOUSELEAVE;
        match msg {
            WM_MOUSEMOVE => {
                let pop = if which == Which::Root { &mut self.root } else { &mut self.sub };
                if !pop.tracking {
                    pop.tracking = true;
                    crate::ui::widgets::track_leave(pop.fg);
                }
                let prev = self.last_pt;
                self.last_pt = p;
                // Scroll arrows.
                let arrow_pop = if self.sub.contains(p) { Some(Which::Sub) } else if self.root.contains(p) { Some(Which::Root) } else { None };
                let dir = match arrow_pop {
                    Some(Which::Sub) => self.sub.arrow_at(p),
                    Some(Which::Root) => self.root.arrow_at(p),
                    None => 0,
                };
                if dir != 0 {
                    if self.scrolling.is_none() {
                        unsafe {
                            SetTimer(Some(self.root.fg), TIMER_SCROLL, 16, None);
                        }
                    }
                    self.scrolling = arrow_pop.map(|w| (w, dir));
                } else if self.scrolling.take().is_some() {
                    unsafe {
                        let _ = KillTimer(Some(self.root.fg), TIMER_SCROLL);
                    }
                }
                if self.sub.contains(p) {
                    let h = self.sub.hit(p);
                    self.kbd_sub = true;
                    unsafe {
                        let _ = KillTimer(Some(self.root.fg), TIMER_SUB);
                    }
                    let mut redraw_root = false;
                    if self.root.hover != self.sub_of {
                        self.root.hover = self.sub_of;
                        redraw_root = true;
                    }
                    if h != self.sub.hover {
                        self.sub.hover = h;
                        self.sub.render(g, pal);
                    }
                    if redraw_root {
                        self.root.render(g, pal);
                    }
                    return MenuEvent::None;
                }
                if self.root.contains(p) {
                    let h = self.root.hit(p);
                    if self.sub.open && h != self.sub_of {
                        if self.toward_sub(prev, p) {
                            // On the way to the submenu: keep it, look again shortly.
                            unsafe {
                                SetTimer(Some(self.root.fg), TIMER_SUB, 220, None);
                            }
                            return MenuEvent::None;
                        }
                        self.close_sub();
                    }
                    if h != self.root.hover {
                        self.root.hover = h;
                        self.kbd_sub = false;
                        if self.sub.open && h != self.sub_of {
                            self.close_sub();
                        }
                        self.root.render(g, pal);
                    }
                    if let Some(i) = h.filter(|&i| self.root.items[i].has_sub()) {
                        self.open_sub(g, pal, i, false);
                    }
                }
                MenuEvent::None
            }
            WM_MOUSELEAVE => {
                match which {
                    Which::Root => {
                        self.root.tracking = false;
                        // Keep the parent row lit while its submenu is open.
                        let keep = if self.sub.open { self.sub_of } else { None };
                        if self.root.hover != keep && !self.sub.contains(self.cursor()) {
                            self.root.hover = keep;
                            self.root.render(g, pal);
                        }
                    }
                    Which::Sub => {
                        self.sub.tracking = false;
                        if self.sub.hover.is_some() {
                            self.sub.hover = None;
                            self.sub.render(g, pal);
                        }
                    }
                }
                MenuEvent::None
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                if !self.root.contains(p) && !self.sub.contains(p) {
                    return MenuEvent::Close;
                }
                MenuEvent::None
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let right = msg == WM_RBUTTONUP;
                if self.sub.contains(p) {
                    if let Some(i) = self.sub.hit(p) {
                        self.start_blink(g, pal, true, i, right);
                    }
                } else if let Some(i) = self.root.hit(p) {
                    if self.root.items[i].has_sub() {
                        self.open_sub(g, pal, i, false);
                    } else {
                        self.start_blink(g, pal, false, i, right);
                    }
                }
                MenuEvent::None
            }
            _ => MenuEvent::None,
        }
    }

    fn cursor(&self) -> POINT {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        p
    }

    pub fn on_wheel(&mut self, g: &Gfx, pal: &Palette, delta: i16) {
        if self.blink.is_some() {
            return;
        }
        let p = self.cursor();
        let step = -(delta as f32 / 120.0) * 3.0 * 24.0 * self.root.s;
        // The rows moved under a pointer that didn't: the highlight follows (a click picks the
        // row under the pointer, not the one that was lit).
        if self.sub.contains(p) {
            if self.sub.scroll_by(step) {
                self.sub.hover = self.sub.hit(p);
                self.sub.render(g, pal);
            }
        } else if self.root.contains(p) && self.root.scroll_by(step) {
            if self.sub.open {
                self.close_sub();
            }
            self.root.hover = self.root.hit(p);
            self.root.render(g, pal);
        }
    }

    /// Timers set on the root menu window.
    pub fn on_timer(&mut self, g: &Gfx, pal: &Palette, id: usize) {
        match id {
            TIMER_SUB => {
                unsafe {
                    let _ = KillTimer(Some(self.root.fg), TIMER_SUB);
                }
                let p = self.cursor();
                if self.sub.contains(p) || !self.root.open {
                    return;
                }
                let h = self.root.hit(p);
                if h != self.sub_of {
                    self.close_sub();
                    self.root.hover = h;
                    self.root.render(g, pal);
                    if let Some(i) = h.filter(|&i| self.root.items[i].has_sub()) {
                        self.open_sub(g, pal, i, false);
                    }
                }
            }
            TIMER_SCROLL => {
                let Some((w, dir)) = self.scrolling else {
                    unsafe {
                        let _ = KillTimer(Some(self.root.fg), TIMER_SCROLL);
                    }
                    return;
                };
                let p = self.cursor();
                let pop = if w == Which::Root { &mut self.root } else { &mut self.sub };
                if pop.arrow_at(p) != dir {
                    // At the end of the list the arrow's strip is a row again: light it.
                    if pop.contains(p) && pop.hover != pop.hit(p) {
                        pop.hover = pop.hit(p);
                        pop.render(g, pal);
                    }
                    self.scrolling = None;
                    unsafe {
                        let _ = KillTimer(Some(self.root.fg), TIMER_SCROLL);
                    }
                    return;
                }
                let s = pop.s;
                if pop.scroll_by(dir as f32 * 5.0 * s) {
                    pop.render(g, pal);
                }
                if w == Which::Root && self.sub.open {
                    self.close_sub();
                }
            }
            _ => {}
        }
    }

    /// Alt pressed or released while the menu has the focus.
    pub fn set_alt(&mut self, g: &Gfx, pal: &Palette, down: bool) {
        if self.root.alt == down {
            return;
        }
        self.root.alt = down;
        self.sub.alt = down;
        if self.root.open {
            self.root.render(g, pal);
        }
        if self.sub.open {
            self.sub.render(g, pal);
        }
    }

    pub fn on_key(&mut self, g: &Gfx, pal: &Palette, vk: VIRTUAL_KEY) -> MenuEvent {
        if !self.root.open || self.blink.is_some() {
            return MenuEvent::None;
        }
        let in_sub = self.kbd_sub && self.sub.open;
        match vk {
            VK_DOWN | VK_UP | VK_HOME | VK_END | VK_PRIOR | VK_NEXT => {
                let pop = if in_sub { &mut self.sub } else { &mut self.root };
                match vk {
                    VK_DOWN => pop.move_hover(1),
                    VK_UP => pop.move_hover(-1),
                    VK_HOME => {
                        pop.hover = pop.first_actionable(false);
                        pop.scroll_into_view();
                    }
                    VK_END => {
                        pop.hover = pop.first_actionable(true);
                        pop.scroll_into_view();
                    }
                    VK_PRIOR => pop.page(-1),
                    _ => pop.page(1),
                }
                pop.render(g, pal);
                if !in_sub && self.sub.open && self.root.hover != self.sub_of {
                    self.close_sub();
                }
                MenuEvent::None
            }
            VK_RIGHT => {
                if in_sub {
                    return MenuEvent::None;
                }
                match self.root.hover.filter(|&i| self.root.items[i].has_sub()) {
                    Some(i) => {
                        self.open_sub(g, pal, i, true);
                        MenuEvent::None
                    }
                    None => MenuEvent::Switch(1),
                }
            }
            VK_LEFT => {
                if in_sub || self.sub.open {
                    self.close_sub();
                    self.root.render(g, pal);
                    MenuEvent::None
                } else {
                    MenuEvent::Switch(-1)
                }
            }
            // In a search field Space is part of the text (WM_CHAR), not "choose".
            VK_SPACE if self.search_active() => MenuEvent::None,
            VK_RETURN | VK_SPACE => {
                if in_sub {
                    if let Some(i) = self.sub.hover {
                        self.start_blink(g, pal, true, i, false);
                    }
                } else if let Some(i) = self.root.hover {
                    if self.root.items[i].has_sub() {
                        self.open_sub(g, pal, i, true);
                    } else {
                        self.start_blink(g, pal, false, i, false);
                    }
                }
                MenuEvent::None
            }
            VK_ESCAPE if self.search_active() && !self.root.items[0].label.is_empty() => {
                // The first Esc clears the search, the next one closes the menu.
                self.set_query(g, pal, String::new());
                MenuEvent::None
            }
            VK_ESCAPE => {
                if self.sub.open {
                    self.close_sub();
                    self.root.render(g, pal);
                    MenuEvent::None
                } else {
                    MenuEvent::Close
                }
            }
            VK_MENU | VK_LMENU | VK_RMENU => {
                self.set_alt(g, pal, true);
                MenuEvent::None
            }
            VK_F4 if unsafe { GetKeyState(VK_MENU.0 as i32) } < 0 => MenuEvent::Close,
            _ => MenuEvent::None,
        }
    }

    /// Type-to-select (rule 36): jump to the next row starting with the typed letters.
    pub fn on_char(&mut self, g: &Gfx, pal: &Palette, ch: char) {
        if !self.root.open || self.blink.is_some() {
            return;
        }
        if self.search_active() {
            // Typing goes into the search field (Backspace deletes, Ctrl+Backspace clears).
            let mut q = self.root.items[0].label.clone();
            match ch {
                '\u{8}' => {
                    q.pop();
                }
                '\u{7f}' => q.clear(),
                c if c.is_control() => return,
                c if q.chars().count() < 60 => q.push(c),
                _ => return,
            }
            self.set_query(g, pal, q);
            return;
        }
        if ch.is_control() {
            return;
        }
        let now = Instant::now();
        if self.typed_at.map(|t| now.duration_since(t).as_millis() > 1000).unwrap_or(true) {
            self.typed.clear();
        }
        self.typed_at = Some(now);
        if ch == ' ' && self.typed.is_empty() {
            return;
        }
        self.typed.extend(ch.to_lowercase());
        let in_sub = self.kbd_sub && self.sub.open;
        let pop = if in_sub { &mut self.sub } else { &mut self.root };
        let n = pop.items.len();
        // A single repeated letter cycles through rows with that letter.
        let start = if self.typed.chars().count() == 1 { pop.hover.map(|h| h + 1).unwrap_or(0) } else { pop.hover.unwrap_or(0) };
        let found = (0..n).map(|k| (start + k) % n).find(|&i| {
            pop.actionable(i) && pop.shown_item(i).map(|it| it.label.to_lowercase().starts_with(&self.typed)).unwrap_or(false)
        });
        if let Some(i) = found {
            pop.hover = Some(i);
            pop.scroll_into_view();
            pop.render(g, pal);
            if !in_sub && self.sub.open && Some(i) != self.sub_of {
                self.close_sub();
            }
        }
    }

    fn start_blink(&mut self, g: &Gfx, pal: &Palette, in_sub: bool, row: usize, secondary: bool) {
        let pop = if in_sub { &mut self.sub } else { &mut self.root };
        let Some(it) = pop.shown_item(row) else { return };
        if !it.enabled || it.has_sub() {
            return;
        }
        let (cmd, data) = (it.cmd, it.data);
        pop.hover = Some(row);
        pop.blink_off = true;
        pop.render(g, pal);
        self.blink = Some((Instant::now(), in_sub, row, secondary, cmd, data));
    }

    /// Is something animating (fade, blink)?
    pub fn animating(&self) -> bool {
        self.blink.is_some() || self.root.anim != Anim::None || self.sub.anim != Anim::None
    }

    /// One animation frame: fades and the selection blink. Returns (still running, a choice
    /// that is ready to run).
    pub fn frame(&mut self, g: &Gfx, pal: &Palette) -> (bool, Option<MenuEvent>) {
        let mut running = self.root.fade_step() | self.sub.fade_step();
        let mut picked = None;
        if let Some((t0, in_sub, _row, secondary, cmd, data)) = self.blink {
            let ms = t0.elapsed().as_millis();
            let pop = if in_sub { &mut self.sub } else { &mut self.root };
            if ms < BLINK_MS {
                running = true;
            } else if ms < BLINK_MS * 2 {
                if pop.blink_off {
                    pop.blink_off = false;
                    pop.render(g, pal);
                }
                running = true;
            } else {
                self.blink = None;
                picked = Some(MenuEvent::Pick { cmd, data, secondary });
            }
        }
        (running, picked)
    }

    /// Re-render both lists (palette change).
    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        if self.root.open {
            self.root.render(g, pal);
        }
        if self.sub.open {
            self.sub.render(g, pal);
        }
    }

    pub fn recover(&mut self, bd: Option<&crate::ui::backdrop::Backdrop>) {
        self.root.host.recover(bd);
        self.sub.host.recover(bd);
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.root.host.set_dark(dark);
        self.sub.host.set_dark(dark);
    }
}

/// Fallback watcher (only while a menu is open without the focus): an outside click or a
/// focus change posts `WM_APP_MENU_WATCH` to the menu window, which closes it.
unsafe extern "system" fn watch_proc(hwnd: HWND, _msg: u32, id: usize, _time: u32) {
    WATCH.tick(hwnd, id, Some(watch_proc));
}

#[cfg(test)]
mod tests {
    use super::split_shortcut;
    #[test]
    fn shortcuts_split() {
        assert_eq!(split_shortcut("Ctrl+Shift+S"), ("Ctrl+Shift+", "S"));
        assert_eq!(split_shortcut("F11"), ("", "F11"));
        assert_eq!(split_shortcut("Ctrl+="), ("Ctrl+", "="));
        assert_eq!(split_shortcut("Win+."), ("Win+", "."));
        assert_eq!(split_shortcut("Ctrl++"), ("Ctrl+", "+"));
    }

    #[test]
    fn search_field_filters_the_pool() {
        use super::{expand_search, MenuItem};
        let pool = vec![
            MenuItem::new("New Tab", 1).detail("File"),
            MenuItem::new("Reopen Closed Tab", 2).detail("File"),
            MenuItem::new("Print…", 3).detail("File"),
            MenuItem::new("Show Next Tab", 4).detail("Window"),
        ];
        let rest = vec![MenuItem::new("Chrome Help", 9)];
        let field = MenuItem::search_field(pool, rest);
        let rows = expand_search(vec![field.clone()]);
        assert_eq!(rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(), vec!["", "Chrome Help"]);
        let mut f = field.clone();
        f.label = "tab".into();
        let rows = expand_search(vec![f]);
        let labels: Vec<&str> = rows.iter().skip(2).map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["New Tab", "Reopen Closed Tab", "Show Next Tab"]);
        assert!(!rows[0].actionable(), "the field itself is never picked");
        let mut f = field;
        f.label = "zzz".into();
        let rows = expand_search(vec![f]);
        assert_eq!(rows[1].label, "No Results");
        assert!(!rows[1].enabled);
    }
}
