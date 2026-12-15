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

pub enum Hit {
    Window(HWND),
    Close(HWND),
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
    sx: i32,
    sy: i32,
    margin: f32,
    cw: f32,
    ch: f32,
    s: f32,
    hover: Option<usize>,
    hover_close: bool,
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
            sx: 0,
            sy: 0,
            margin: 0.0,
            cw: 0.0,
            ch: 0.0,
            s: 1.0,
            hover: None,
            hover_close: false,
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

    /// Show the card for `windows` above the dock: centered on `cx`, bottom edge at `bottom`.
    /// Returns false when nothing could be previewed.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, g: &Gfx, pal: &Palette, key: &str, windows: &[HWND], cx: i32, bottom: i32, mon: RECT, s: f32) -> bool {
        self.release();
        self.s = s;
        self.hover = None;
        self.hover_close = false;
        if let Ok(f) = g.text_format(12.0 * s, DWRITE_FONT_WEIGHT_NORMAL) {
            self.fmt = f;
        }
        if let Ok(f) = g.icon_format_shared(9.0 * s) {
            self.close_fmt = f;
        }
        let pad = (12.0 * s).round();
        let gap = (12.0 * s).round();
        let title_h = (26.0 * s).round();
        let (max_w, max_h) = (232.0 * s, 146.0 * s);
        let min_cell = 128.0 * s;
        self.margin = (28.0 * s).ceil();
        self.more = None;

        // The most recently used windows first (live z-order, not the last rescan's order).
        let ordered = crate::ui::dock::z_sorted(windows);
        let extra = ordered.len().saturating_sub(MAX_WINDOWS);

        // Register thumbnails first: their source size decides the layout.
        let mut sized: Vec<(HWND, isize, RECT, f32, f32)> = Vec::new();
        for &h in ordered.iter().take(MAX_WINDOWS) {
            if let Ok(t) = unsafe { DwmRegisterThumbnail(self.fg, h) } {
                match unsafe { DwmQueryThumbnailSourceSize(t) } {
                    Ok(sz) if sz.cx > 4 && sz.cy > 4 => {
                        let src = visible_source(h, sz);
                        let (cw, ch) = ((src.right - src.left) as f32, (src.bottom - src.top) as f32);
                        let k = (max_w / cw).min(max_h / ch);
                        sized.push((h, t, src, (cw * k).round(), (ch * k).round()));
                    }
                    _ => unsafe {
                        let _ = DwmUnregisterThumbnail(t);
                    },
                }
            }
        }
        if sized.is_empty() {
            self.hide();
            return false;
        }
        let more_text = if extra > 0 { format!("+{extra} more") } else { String::new() };
        let more_w = if extra > 0 { (g.measure(&self.fmt, &more_text) + 16.0 * s).ceil() } else { 0.0 };
        let mut cells: Vec<f32> = sized.iter().map(|e| e.3.max(min_cell)).collect();
        let fixed = pad * 2.0 + gap * (cells.len() - 1) as f32 + if extra > 0 { gap + more_w } else { 0.0 };
        // Never wider than the monitor: shrink the thumbnails (and cells) to fit.
        let avail = (mon.right - mon.left) as f32 - 16.0 * s;
        let want: f32 = cells.iter().sum();
        if fixed + want > avail && want > 0.0 {
            let k = clampf((avail - fixed) / want, 0.15, 1.0);
            for e in &mut sized {
                e.3 = (e.3 * k).floor().max(8.0);
                e.4 = (e.4 * k).floor().max(8.0);
            }
            for c in &mut cells {
                *c = (*c * k).floor().max(24.0 * s);
            }
        }
        let row_h = sized.iter().map(|e| e.4).fold(0.0f32, f32::max);
        self.cw = (fixed + cells.iter().sum::<f32>()).ceil();
        self.ch = (pad + row_h + 6.0 * s + title_h + pad * 0.5).ceil();

        let x = clampf(cx as f32 - self.cw / 2.0, mon.left as f32 + 8.0 * s, mon.right as f32 - self.cw - 8.0 * s).round();
        let top = (bottom as f32 - self.ch).max(mon.top as f32).round();
        self.sx = x as i32 - self.margin as i32;
        self.sy = top as i32 - self.margin as i32;
        let (sw, sh) = ((self.cw + self.margin * 2.0) as i32, (self.ch + self.margin * 2.0) as i32);
        let _ = self.surf.resize(sw, sh);

        let (m, mut cx0) = (self.margin, self.margin + pad);
        for ((h, t, src, tw, th), cell_w) in sized.into_iter().zip(cells) {
            let il = (cx0 + (cell_w - tw) / 2.0).round();
            let it = (m + pad + (row_h - th) / 2.0).round();
            let title_top = m + pad + row_h + 6.0 * s;
            let cs = 18.0 * s;
            let mut title = sysinfo::window_title(h);
            if title.trim().is_empty() {
                title = "Untitled".into();
            }
            let mut title = fit_text(g, &self.fmt, &title, cell_w - cs - 10.0 * s);
            if title.is_empty() {
                title = "…".into();
            }
            self.entries.push(Entry {
                hwnd: h,
                title,
                thumb: t,
                img: rf(il, it, il + tw, it + th),
                src,
                cell: rf(cx0 - 6.0 * s, m + pad - 6.0 * s, cx0 + cell_w + 6.0 * s, title_top + title_h),
                close: rf(cx0 + cell_w - cs, title_top + (title_h - cs) / 2.0, cx0 + cell_w, title_top + (title_h + cs) / 2.0),
            });
            cx0 += cell_w + gap;
        }
        if extra > 0 {
            self.more = Some((more_text, rf(cx0, m + pad, cx0 + more_w, m + pad + row_h)));
        }
        self.key = key.to_string();

        self.host.place(x as i32, top as i32, self.cw as i32, self.ch as i32, RADIUS * s, true);
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, sw, sh, SWP_NOACTIVATE);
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

    pub fn hide(&mut self) {
        self.release();
        self.key.clear();
        self.tracking = false;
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
            let c = e.close;
            let pad = 4.0 * self.s;
            if x >= c.left - pad && x <= c.right + pad && y >= c.top - pad && y <= c.bottom + pad {
                return Some(Hit::Close(e.hwnd));
            }
            let r = e.cell;
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                return Some(Hit::Window(e.hwnd));
            }
        }
        None
    }

    /// Update the hover state. true = needs a redraw.
    pub fn on_move(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        let (mut hv, mut close) = (None, false);
        for (i, e) in self.entries.iter().enumerate() {
            let r = e.cell;
            if x >= r.left && x <= r.right && y >= r.top && y <= r.bottom {
                hv = Some(i);
                let c = e.close;
                let pad = 4.0 * self.s;
                close = x >= c.left - pad && x <= c.right + pad && y >= c.top - pad && y <= c.bottom + pad;
            }
        }
        if hv != self.hover || close != self.hover_close {
            self.hover = hv;
            self.hover_close = close;
            self.render(g, pal);
        }
    }

    pub fn on_leave(&mut self, g: &Gfx, pal: &Palette) {
        self.tracking = false;
        if self.hover.is_some() {
            self.hover = None;
            self.hover_close = false;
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
                    brush.SetColor(&pal.hover);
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
                    brush.SetColor(&if self.hover_close { col(1.0, 0.27, 0.23, 1.0) } else { pal.control });
                    rt.FillEllipse(&D2D1_ELLIPSE { point: pt(ccx, ccy), radiusX: rad, radiusY: rad }, &brush);
                    brush.SetColor(&if self.hover_close { col(1.0, 1.0, 1.0, 1.0) } else { pal.text2 });
                    let x: Vec<u16> = "\u{E8BB}".encode_utf16().collect();
                    rt.DrawText(&x, &self.close_fmt, &c, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
            if let Some((t, r)) = &self.more {
                brush.SetColor(&pal.text2);
                let v: Vec<u16> = t.encode_utf16().collect();
                rt.DrawText(&v, &self.fmt, r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
            let _ = rt.EndDraw(None, None);
        }
        let (a, _) = fade_alpha(self.fade);
        self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        self.place_thumbs(a);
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
