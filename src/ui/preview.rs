//! Window previews: hover a running app in the dock and its windows appear live above it.
//!
//! The live images are DWM thumbnails (composited by DWM on the GPU, always current,
//! no capture inside aroot). This module only draws the glass card, titles and the close
//! buttons around them in the usual layered window.

use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::system::sysinfo;
use crate::ui::backdrop::GlassHost;
use crate::ui::gfx::*;

const RADIUS: f32 = crate::ui::radii::POPOVER;
const MAX_WINDOWS: usize = 5;

/// A window about to get its place in the card.
struct Shot {
    hwnd: HWND,
    title: String,
    thumb: isize,
    src: RECT,
    /// Thumbnail size (px).
    w: f32,
    h: f32,
}

struct Entry {
    hwnd: HWND,
    title: String,
    thumb: isize,
    /// Thumbnail rect (surface coordinates).
    img: D2D_RECT_F,
    /// Part of the source window shown (its visible frame, without the invisible resize borders).
    src: RECT,
    /// Whole cell incl. title row (surface coordinates).
    cell: D2D_RECT_F,
    close: D2D_RECT_F,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Hit {
    Window(HWND),
    Close(HWND),
    /// "+N more": the windows the card has no room for.
    More,
}

pub struct Preview {
    pub bg: HWND,
    pub fg: HWND,
    pub host: GlassHost,
    surf: Surface,
    pub open: bool,
    /// Dock item key the card belongs to.
    pub key: String,
    entries: Vec<Entry>,
    /// Every window the card was opened for, also the ones behind "+N more" (sorted).
    wins: Vec<isize>,
    sx: i32,
    sy: i32,
    margin: f32,
    cw: f32,
    ch: f32,
    s: f32,
    hover: Option<usize>,
    hover_close: bool,
    hover_more: bool,
    /// What the button went down on (it shows darker, and the release has to be there too).
    pressed: Option<Hit>,
    pub tracking: bool,
    fmt: IDWriteTextFormat,
    close_fmt: IDWriteTextFormat,
    fade: Option<Instant>,
    /// "+N more" note when the app has more windows than the card shows: (text, rect).
    more: Option<(String, D2D_RECT_F)>,
}

impl Preview {
    pub fn new(g: &Gfx, host: GlassHost, fg: HWND) -> windows::core::Result<Preview> {
        Ok(Preview {
            bg: host.hwnd,
            fg,
            host,
            surf: Surface::new(g, 1, 1)?,
            open: false,
            key: String::new(),
            entries: Vec::new(),
            wins: Vec::new(),
            sx: 0,
            sy: 0,
            margin: 0.0,
            cw: 0.0,
            ch: 0.0,
            s: 1.0,
            hover: None,
            hover_close: false,
            hover_more: false,
            pressed: None,
            tracking: false,
            fmt: g.text_format(12.0, DWRITE_FONT_WEIGHT_NORMAL)?,
            close_fmt: g.icon_format(10.0)?,
            fade: None,
            more: None,
        })
    }

    fn release(&mut self) {
        for e in self.entries.drain(..) {
            unsafe {
                let _ = DwmUnregisterThumbnail(e.thumb);
            }
        }
    }

    /// How many windows the card stands for ("+N more" included).
    pub fn count(&self) -> usize {
        self.wins.len()
    }

    /// Does the card show exactly these windows?
    pub fn shows(&self, windows: &[HWND]) -> bool {
        self.wins == sorted_ids(windows)
    }

    /// Show the card for `windows` of the app `name` above the dock: centered on `cx`, bottom edge at `bottom`.
    /// Called again while it is open for the same app (a window opened or closed), the windows
    /// already there keep their order and the card stays under the pointer.
    /// Returns false when nothing could be previewed.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, key: &str, name: &str, windows: &[HWND], cx: i32, bottom: i32, mon: RECT, s: f32) -> bool {
        let same = self.open && self.key == key;
        let before: Vec<HWND> = if same { self.entries.iter().map(|e| e.hwnd).collect() } else { Vec::new() };
        let mut p = POINT::default();
        let hold = unsafe { GetCursorPos(&mut p) }.is_ok() && same && self.contains_screen(p);
        self.release();
        self.wins = sorted_ids(windows);

        // The most recently used windows first (live z-order, not the last rescan's order).
        let ordered = keep_order(&before, crate::ui::dock::z_sorted(windows));
        let extra = ordered.len().saturating_sub(MAX_WINDOWS);

        // Register thumbnails first: their source size decides the layout.
        let (max_w, max_h) = (232.0 * s, 146.0 * s);
        let mut shots: Vec<Shot> = Vec::new();
        for &h in ordered.iter().take(MAX_WINDOWS) {
            if let Ok(t) = unsafe { DwmRegisterThumbnail(self.fg, h) } {
                match unsafe { DwmQueryThumbnailSourceSize(t) } {
                    Ok(sz) if sz.cx > 4 && sz.cy > 4 => {
                        let src = visible_source(h, sz);
                        let (cw, ch) = ((src.right - src.left) as f32, (src.bottom - src.top) as f32);
                        let k = (max_w / cw).min(max_h / ch);
                        shots.push(Shot { hwnd: h, title: without_app(&sysinfo::window_title(h), name).to_string(), thumb: t, src, w: (cw * k).round(), h: (ch * k).round() });
                    }
                    _ => unsafe {
                        let _ = DwmUnregisterThumbnail(t);
                    },
                }
            }
        }
        if shots.is_empty() {
            self.hide();
            return false;
        }
        self.key = key.to_string();
        let (x, top) = self.lay_out(g, shots, extra, cx, bottom, mon, s, hold.then_some(p.x));
        if hold {
            self.hover_at((p.x - self.sx) as f32, (p.y - self.sy) as f32);
        }

        self.host.place(x, top, self.cw as i32, self.ch as i32, RADIUS * s, true);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, self.surf.w, self.surf.h, SWP_NOACTIVATE);
        }
        if !self.open {
            self.fade = Some(Instant::now());
            self.host.set_opacity(0.0);
        }
        self.render(g, pal);
        unsafe {
            let _ = ShowWindow(self.bg, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(self.fg, SW_SHOWNOACTIVATE);
        }
        self.open = true;
        true
    }

    /// Sizes the card and places its cells. Returns the card's screen position; `hold` = a screen
    /// x that stays over it.
    #[allow(clippy::too_many_arguments)]
    fn lay_out(&mut self, g: &Gfx, mut shots: Vec<Shot>, extra: usize, cx: i32, bottom: i32, mon: RECT, s: f32, hold: Option<i32>) -> (i32, i32) {
        self.s = s;
        self.hover = None;
        self.hover_close = false;
        self.hover_more = false;
        if let Ok(f) = g.text_format(12.0 * s, DWRITE_FONT_WEIGHT_NORMAL) {
            self.fmt = f;
        }
        if let Ok(f) = g.icon_format_shared(9.0 * s) {
            self.close_fmt = f;
        }
        let pad = (12.0 * s).round();
        let gap = (12.0 * s).round();
        let title_h = (26.0 * s).round();
        let min_cell = 128.0 * s;
        self.margin = (28.0 * s).ceil();
        self.more = None;
        let more_text = if extra > 0 { format!("+{extra} more") } else { String::new() };
        let more_w = if extra > 0 { (g.measure(&self.fmt, &more_text) + 16.0 * s).ceil() } else { 0.0 };
        let mut cells: Vec<f32> = shots.iter().map(|e| e.w.max(min_cell)).collect();
        let fixed = pad * 2.0 + gap * (cells.len() - 1) as f32 + if extra > 0 { gap + more_w } else { 0.0 };
        // Never wider than the monitor: shrink the thumbnails (and cells) to fit.
        let avail = (mon.right - mon.left) as f32 - 16.0 * s;
        let want: f32 = cells.iter().sum();
        if fixed + want > avail && want > 0.0 {
            let k = clampf((avail - fixed) / want, 0.15, 1.0);
            for e in &mut shots {
                e.w = (e.w * k).floor().max(8.0);
                e.h = (e.h * k).floor().max(8.0);
            }
            for c in &mut cells {
                *c = (*c * k).floor().max(24.0 * s);
            }
        }
        let row_h = shots.iter().map(|e| e.h).fold(0.0f32, f32::max);
        self.cw = (fixed + cells.iter().sum::<f32>()).ceil();
        self.ch = (pad + row_h + 6.0 * s + title_h + pad * 0.5).ceil();

        let x = card_x(cx as f32, self.cw, (mon.left as f32 + 8.0 * s, mon.right as f32 - 8.0 * s), hold.map(|x| x as f32), pad).round();
        let top = (bottom as f32 - self.ch).max(mon.top as f32).round();
        self.sx = x as i32 - self.margin as i32;
        self.sy = top as i32 - self.margin as i32;
        let (sw, sh) = ((self.cw + self.margin * 2.0) as i32, (self.ch + self.margin * 2.0) as i32);
        let _ = self.surf.resize(sw, sh);

        let (m, mut cx0) = (self.margin, self.margin + pad);
        for (e, cell_w) in shots.into_iter().zip(cells) {
            let il = (cx0 + (cell_w - e.w) / 2.0).round();
            let it = (m + pad + (row_h - e.h) / 2.0).round();
            let title_top = m + pad + row_h + 6.0 * s;
            let cs = 18.0 * s;
            let title = if e.title.trim().is_empty() { "Untitled" } else { &e.title };
            let mut title = fit_text(g, &self.fmt, title, cell_w - cs - 10.0 * s);
            if title.is_empty() {
                title = "…".into();
            }
            self.entries.push(Entry {
                hwnd: e.hwnd,
                title,
                thumb: e.thumb,
                img: rf(il, it, il + e.w, it + e.h),
                src: e.src,
                cell: rf(cx0 - 6.0 * s, m + pad - 6.0 * s, cx0 + cell_w + 6.0 * s, title_top + title_h),
                close: rf(cx0 + cell_w - cs, title_top + (title_h - cs) / 2.0, cx0 + cell_w, title_top + (title_h + cs) / 2.0),
            });
            cx0 += cell_w + gap;
        }
        if extra > 0 {
            self.more = Some((more_text, rf(cx0, m + pad, cx0 + more_w, m + pad + row_h)));
        }
        (x as i32, top as i32)
    }

    pub fn hide(&mut self) {
        self.release();
        self.wins.clear();
        self.key.clear();
        self.tracking = false;
        self.pressed = None;
        if !self.open {
            return;
        }
        self.open = false;
        self.fade = None;
        unsafe {
            let _ = ShowWindow(self.fg, SW_HIDE);
            let _ = ShowWindow(self.bg, SW_HIDE);
        }
        self.host.set_opacity(0.0);
        self.surf.release();
    }

    pub fn fade_step(&mut self) -> bool {
        if !self.open || self.fade.is_none() {
            return false;
        }
        let (a, running) = fade_alpha(self.fade);
        crate::ui::widgets::fade::apply(&self.host, self.fg, a);
        self.place_thumbs(a);
        if !running {
            self.fade = None;
        }
        running
    }

    fn place_thumbs(&self, alpha: f32) {
        for (i, e) in self.entries.iter().enumerate() {
            // Hovered window pops slightly, like a lens.
            let grow = if self.hover == Some(i) && !self.hover_close { 3.0 * self.s } else { 0.0 };
            let r = e.img;
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
                rcDestination: RECT {
                    left: (r.left - grow) as i32,
                    top: (r.top - grow) as i32,
                    right: (r.right + grow) as i32,
                    bottom: (r.bottom + grow) as i32,
                },
                rcSource: e.src,
                opacity: (alpha.clamp(0.0, 1.0) * 255.0) as u8,
                fVisible: true.into(),
                fSourceClientAreaOnly: false.into(),
            };
            unsafe {
                let _ = DwmUpdateThumbnailProperties(e.thumb, &props);
            }
        }
    }

    pub fn inside(&self, x: f32, y: f32) -> bool {
        let m = self.margin;
        x >= m && x <= m + self.cw && y >= m && y <= m + self.ch
    }

    /// Is a screen point over the card?
    pub fn contains_screen(&self, p: POINT) -> bool {
        self.open && self.inside((p.x - self.sx) as f32, (p.y - self.sy) as f32)
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        for e in &self.entries {
            if in_close(&e.close, x, y, self.s) {
                return Some(Hit::Close(e.hwnd));
            }
            let r = e.cell;
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                return Some(Hit::Window(e.hwnd));
            }
        }
        self.in_more(x, y).then_some(Hit::More)
    }

    fn in_more(&self, x: f32, y: f32) -> bool {
        self.more.as_ref().is_some_and(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
    }

    /// `down` = the left button is held.
    pub fn on_move(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32, down: bool) {
        // Released where we didn't see it: not held any more.
        let let_go = !down && self.pressed.take().is_some();
        if self.hover_at(x, y) || let_go {
            self.render(g, pal);
        }
    }

    pub fn on_down(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        self.hover_at(x, y);
        self.pressed = self.hit(x, y);
        self.render(g, pal);
    }

    /// The button came up: what was clicked (pressed and released on the same thing).
    pub fn on_up(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Hit> {
        let p = self.pressed.take()?;
        self.render(g, pal);
        self.hit(x, y).filter(|h| *h == p)
    }

    /// Held, with the pointer still on it.
    fn held(&self, h: Hit) -> bool {
        self.pressed == Some(h)
            && match h {
                Hit::Window(w) => !self.hover_close && self.hover.and_then(|i| self.entries.get(i)).is_some_and(|e| e.hwnd == w),
                Hit::Close(w) => self.hover_close && self.hover.and_then(|i| self.entries.get(i)).is_some_and(|e| e.hwnd == w),
                Hit::More => self.hover_more,
            }
    }

    /// The hover state for a pointer at (x, y). true = it changed.
    fn hover_at(&mut self, x: f32, y: f32) -> bool {
        let at = |h: HWND| self.entries.iter().position(|e| e.hwnd == h);
        let new = match self.hit(x, y) {
            Some(Hit::Window(h)) => (at(h), false, false),
            Some(Hit::Close(h)) => (at(h), true, false),
            Some(Hit::More) => (None, false, true),
            None => (None, false, false),
        };
        let old = (self.hover, self.hover_close, self.hover_more);
        (self.hover, self.hover_close, self.hover_more) = new;
        new != old
    }

    pub fn on_leave(&mut self, g: &Gfx, pal: &Palette) {
        self.tracking = false;
        self.pressed = None;
        if self.hover.is_some() || self.hover_more {
            self.hover = None;
            self.hover_close = false;
            self.hover_more = false;
            self.render(g, pal);
        }
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        let s = self.s;
        let m = self.margin;
        let rt: &ID2D1RenderTarget = &self.surf.rt;
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            draw_glass(g, rt, rf(m, m, m + self.cw, m + self.ch), RADIUS * s, s, pal, pal.menu_glass, true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            for (i, e) in self.entries.iter().enumerate() {
                let hot = self.hover == Some(i);
                if hot {
                    // Held: about twice the hover (as in the panels).
                    let k = if self.held(Hit::Window(e.hwnd)) { 2.0 } else { 1.0 };
                    brush.SetColor(&with_a(pal.hover, pal.hover.a * k));
                    let c = e.cell;
                    rt.FillRoundedRectangle(&rr(c.left, c.top, c.right, c.bottom, 10.0 * s), &brush);
                }
                // Backing behind the live image (visible while DWM fades it in).
                brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.25 } else { 0.08 }));
                let r = e.img;
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 6.0 * s), &brush);

                let tr = rf(e.cell.left + 6.0 * s, e.close.top - 6.0 * s, e.close.left - 4.0 * s, e.close.bottom + 6.0 * s);
                brush.SetColor(&if hot { pal.text } else { with_a(pal.text, pal.text.a * 0.82) });
                let v: Vec<u16> = e.title.encode_utf16().collect();
                rt.DrawText(&v, &self.fmt, &tr, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);

                if hot {
                    let c = e.close;
                    let (ccx, ccy) = ((c.left + c.right) / 2.0, (c.top + c.bottom) / 2.0);
                    let rad = (c.right - c.left) / 2.0;
                    brush.SetColor(&if self.held(Hit::Close(e.hwnd)) {
                        col(0.74, 0.17, 0.14, 1.0)
                    } else if self.hover_close {
                        col(1.0, 0.27, 0.23, 1.0)
                    } else {
                        pal.control
                    });
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(ccx, ccy), radiusX: rad, radiusY: rad }, &brush);
                    brush.SetColor(&if self.hover_close { col(1.0, 1.0, 1.0, 1.0) } else { pal.text2 });
                    let x: Vec<u16> = "\u{E8BB}".encode_utf16().collect();
                    rt.DrawText(&x, &self.close_fmt, &c, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
            if let Some((t, r)) = &self.more {
                // A button: the rest of the app's windows as a list.
                let h = 26.0 * s;
                let cy = (r.top + r.bottom) / 2.0;
                if self.hover_more {
                    let k = if self.held(Hit::More) { 2.0 } else { 1.0 };
                    brush.SetColor(&with_a(pal.hover, pal.hover.a * k));
                    rt.FillRoundedRectangle(&rr(r.left, cy - h / 2.0, r.right, cy + h / 2.0, h / 2.0), &brush);
                }
                brush.SetColor(&if self.hover_more { pal.text } else { pal.text2 });
                let v: Vec<u16> = t.encode_utf16().collect();
                let r = &rf(r.left + 8.0 * s, r.top, r.right, r.bottom);
                rt.DrawText(&v, &self.fmt, r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            let _ = rt.EndDraw(None, None);
        }
        let (a, _) = fade_alpha(self.fade);
        self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        self.place_thumbs(a);
    }
}

/// The close button takes clicks this far around it (DIP): 28 x 28 and a little, for an 18 DIP
/// circle (HIG: at least 28).
const CLOSE_PAD: f32 = 5.5;

fn in_close(c: &D2D_RECT_F, x: f32, y: f32, s: f32) -> bool {
    let pad = CLOSE_PAD * s;
    x >= c.left - pad && x <= c.right + pad && y >= c.top - pad && y <= c.bottom + pad
}

/// A window title without the app's name at its end ("Notes - Notepad"): the card hangs over the
/// app's icon, so it only takes room. Kept when nothing else is in it.
fn without_app<'a>(title: &'a str, app: &str) -> &'a str {
    // (Edge writes its name with an invisible space; browsers name their maker or leave it out.)
    let plain = |t: &str| {
        let t = t.replace('\u{200b}', "").trim().to_lowercase();
        ["google ", "microsoft ", "mozilla "].iter().find_map(|m| t.strip_prefix(m)).unwrap_or(&t).to_string()
    };
    let app = plain(app);
    let cut = [" - ", " – ", " — "].iter().filter_map(|sep| title.rfind(sep).map(|i| (i, i + sep.len()))).max();
    match cut {
        Some((end, name)) if !app.is_empty() && plain(&title[name..]) == app && !title[..end].trim().is_empty() => title[..end].trim_end(),
        _ => title,
    }
}

fn sorted_ids(windows: &[HWND]) -> Vec<isize> {
    let mut v: Vec<isize> = windows.iter().map(|h| h.0 as isize).collect();
    v.sort_unstable();
    v
}

/// `now`, with the windows the card already shows first and in the order it shows them.
fn keep_order(before: &[HWND], now: Vec<HWND>) -> Vec<HWND> {
    let mut v: Vec<HWND> = before.iter().copied().filter(|h| now.contains(h)).collect();
    v.extend(now.into_iter().filter(|h| !before.contains(h)));
    v
}

/// Left edge of a card `cw` wide centred on `cx`, inside `room` (left, right); `hold` = an x that
/// stays at least `pad` inside it.
fn card_x(cx: f32, cw: f32, room: (f32, f32), hold: Option<f32>, pad: f32) -> f32 {
    let mut x = cx - cw / 2.0;
    if let Some(p) = hold {
        x = clampf(x, p - cw + pad, p - pad);
    }
    clampf(x, room.0, room.1 - cw)
}

/// `--dock-render`: the card with sample windows (grey where DWM puts the live images), "+N more"
/// at rest and under the pointer, light and dark. No window.
#[cfg(aroot_dev)]
pub fn render_png(g: &Gfx, dir: &std::path::Path, s: f32) {
    for dark in [false, true] {
        let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        let Ok(mut p) = Preview::new(g, GlassHost::new(None, HWND::default(), true), HWND::default()) else { return };
        let shots = [(without_app("Report.docx - Word", "Word"), 232.0, 146.0), ("A long window title that has to be cut", 200.0, 146.0), ("", 110.0, 146.0)]
            .map(|(t, w, h)| Shot { hwnd: HWND::default(), title: t.into(), thumb: 0, src: RECT::default(), w: w * s, h: h * s });
        p.lay_out(g, shots.into(), 4, 800, 600, RECT { left: 0, top: 0, right: 2560, bottom: 1440 }, s, None);
        // (The samples need windows of their own to be told apart.)
        for (i, e) in p.entries.iter_mut().enumerate() {
            e.hwnd = HWND((i + 1) as *mut _);
        }
        let mid = |r: &D2D_RECT_F| ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        let (more, cell, close) = (p.more.as_ref().map(|(_, r)| mid(r)), mid(&p.entries[0].img), mid(&p.entries[0].close));
        for (name, at, down) in [("", None, false), ("-more", more, false), ("-hover", Some(cell), false), ("-press", Some(cell), true), ("-close", Some(close), false), ("-close-press", Some(close), true)] {
            p.pressed = None;
            match at {
                Some((x, y)) if down => p.on_down(g, &pal, x, y),
                Some((x, y)) => p.on_move(g, &pal, x, y, false),
                None => {}
            }
            p.render(g, &pal);
            let _ = p.surf.save_png(&dir.join(format!("preview-{}{name}.png", if dark { "dark" } else { "light" })));
        }
    }
}

/// The part of a window's DWM thumbnail that is actually visible on screen: its extended frame
/// bounds, so the invisible resize borders don't show as black edges. `sz` = thumbnail source size.
///
/// As in the genie's `place_thumb`: the source rect counts from the window rect's corner
/// (invisible borders included) in the thumbnail's own pixels. Its size is the visible frame's
/// on Win11 (or the window rect's): one screen pixel is one source pixel then; only a
/// DPI-scaled app has a smaller source (scale by size / frame). Scaling by size / window rect
/// stretched the copy ~2%, and clamping to the size cut the far edge.
pub(crate) fn visible_source(h: HWND, sz: SIZE) -> RECT {
    let full = RECT { left: 0, top: 0, right: sz.cx, bottom: sz.cy };
    unsafe {
        let (l, t, r, b) = if IsIconic(h).as_bool() {
            // Minimized: no live frame bounds. Standard resizable frames have invisible
            // borders left/right/bottom of this size (the top edge is visible).
            let style = WINDOW_STYLE(GetWindowLongPtrW(h, GWL_STYLE) as u32);
            if !style.contains(WS_THICKFRAME) {
                return full;
            }
            let dpi = GetDpiForWindow(h).max(96);
            let bw = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
            (bw, 0, sz.cx - bw, sz.cy - bw)
        } else {
            let mut wr = RECT::default();
            let mut fr = RECT::default();
            if GetWindowRect(h, &mut wr).is_err()
                || DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err()
            {
                return full;
            }
            let (ww, wh) = (wr.right - wr.left, wr.bottom - wr.top);
            let (fw, fh) = (fr.right - fr.left, fr.bottom - fr.top);
            if ww <= 0 || wh <= 0 || fw <= 0 || fh <= 0 {
                return full;
            }
            let near = |a: i32, b: i32| (a - b).abs() <= 1;
            let one = (near(sz.cx, fw) && near(sz.cy, fh)) || (near(sz.cx, ww) && near(sz.cy, wh));
            let (kx, ky) = if one { (1.0, 1.0) } else { (sz.cx as f32 / fw as f32, sz.cy as f32 / fh as f32) };
            let r = (
                ((fr.left - wr.left) as f32 * kx).round() as i32,
                ((fr.top - wr.top) as f32 * ky).round() as i32,
                ((fr.right - wr.left) as f32 * kx).round() as i32,
                ((fr.bottom - wr.top) as f32 * ky).round() as i32,
            );
            // (Not clamped to the reported size: it counts from the frame, the rect from the window.)
            let r = RECT { left: r.0.max(0), top: r.1.max(0), right: r.2, bottom: r.3 };
            return if r.right - r.left < 8 || r.bottom - r.top < 8 { full } else { r };
        };
        let r = RECT { left: l.max(0), top: t.max(0), right: r.min(sz.cx), bottom: b.min(sz.cy) };
        if r.right - r.left < 8 || r.bottom - r.top < 8 {
            full
        } else {
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(v: &[isize]) -> Vec<HWND> {
        v.iter().map(|&x| HWND(x as *mut _)).collect()
    }

    #[test]
    fn windows_keep_their_place_when_one_closes_or_opens() {
        // Nothing shown yet: as given (most recent first).
        assert_eq!(keep_order(&[], h(&[3, 1, 2])), h(&[3, 1, 2]));
        // 1 closed, 4 opened and is on top now: the others stay where they are.
        assert_eq!(keep_order(&h(&[3, 1, 2]), h(&[4, 2, 3])), h(&[3, 2, 4]));
    }

    #[test]
    fn titles_leave_out_the_app() {
        assert_eq!(without_app("Notes - Notepad", "Notepad"), "Notes");
        assert_eq!(without_app("a - b.rs - aroot - Visual Studio Code", "Visual Studio Code"), "a - b.rs - aroot");
        assert_eq!(without_app("News - Google Chrome", "Google Chrome"), "News");
        assert_eq!(without_app("News - Personal - Microsoft\u{200b} Edge", "Microsoft Edge"), "News - Personal");
        assert_eq!(without_app("News — Mozilla Firefox", "Firefox"), "News");
        assert_eq!(without_app("Song – spotify", "Spotify"), "Song");
        // Another name, or nothing else: as it is.
        assert_eq!(without_app("Trip - Day 2", "Notepad"), "Trip - Day 2");
        for t in ["Notepad", " - Notepad", "Notepad - ", ""] {
            assert_eq!(without_app(t, "Notepad"), t);
        }
        assert_eq!(without_app("Notes - ", ""), "Notes - ");
    }

    #[test]
    fn the_close_button_is_easy_to_hit() {
        // An 18 DIP circle at (100, 100) - (118, 118): 28 x 28 DIP around its middle count.
        for s in [1.0, 1.5] {
            let c = rf(100.0, 100.0, 100.0 + 18.0 * s, 100.0 + 18.0 * s);
            let m = 100.0 + 9.0 * s;
            for (dx, dy) in [(14.0, 0.0), (-14.0, 0.0), (0.0, 14.0), (0.0, -14.0), (14.0, 14.0)] {
                assert!(in_close(&c, m + dx * s, m + dy * s, s));
            }
            assert!(!in_close(&c, m + 16.0 * s, m, s));
        }
    }

    #[test]
    fn the_card_stays_under_the_pointer() {
        let room = (8.0, 1912.0);
        assert_eq!(card_x(960.0, 400.0, room, None, 12.0), 760.0);
        // It got narrower: moved just enough, still inside the monitor.
        assert_eq!(card_x(960.0, 200.0, room, Some(1140.0), 12.0), 952.0);
        assert_eq!(card_x(960.0, 400.0, room, Some(1000.0), 12.0), 760.0);
        assert_eq!(card_x(20.0, 400.0, room, None, 12.0), 8.0);
    }
}
