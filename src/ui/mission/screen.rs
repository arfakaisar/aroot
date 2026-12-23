//! One display's part of Mission Control: its three windows, the thumbnails of the windows on it
//! and where they are right now, its strip, and the drawing of its layer.

use super::strip::{State, Strip, View};
use super::*;

/// A window shown: its live thumbnail and where it goes.
pub(super) struct Entry {
    pub hwnd: HWND,
    pub title: String,
    pub thumb: isize,
    /// Part of the window shown (its visible frame).
    pub src: RECT,
    /// The window's frame on screen and its slot, relative to the overlay's top-left (pixels).
    pub real: Rect,
    pub slot: Rect,
    pub radius: f32,
    /// Minimized (App Exposé's row): it has no place on screen to come from.
    pub mini: bool,
    /// Where it was when the windows began to rearrange (None = it joins).
    pub was: Option<Rect>,
    /// It goes with this rearrangement.
    pub leaving: bool,
}

impl Entry {
    pub fn unregister(&self) {
        unsafe {
            let _ = DwmUnregisterThumbnail(self.thumb);
        }
    }
}

/// How far windows that join or go travel while they fade (DIP).
const RISE: f32 = 26.0;

/// What of an entry decides where it is.
#[derive(Clone, Copy, Debug)]
pub(super) struct Way {
    pub real: Rect,
    pub slot: Rect,
    pub mini: bool,
    pub was: Option<Rect>,
    pub leaving: bool,
}

/// Where a window is and how opaque: at `v` on the way in or out (0 = where the window is, 1 =
/// spread out), or at `u` of a rearrangement. Reduce Motion: a crossfade in place.
pub(super) fn pose(w: &Way, v: f32, u: Option<f32>, reduce: bool, rise: f32) -> (Rect, f32) {
    let up = |k: f32| if reduce { w.slot } else { w.slot.moved(0.0, rise * (1.0 - k)) };
    match (u, w.was) {
        (Some(u), Some(was)) if w.leaving => (was, 1.0 - u),
        (Some(u), Some(was)) if reduce => {
            if was == w.slot {
                (was, 1.0)
            } else if u < 0.5 {
                (was, 1.0 - 2.0 * u)
            } else {
                (w.slot, 2.0 * u - 1.0)
            }
        }
        (Some(u), Some(was)) => (was.lerp(&w.slot, u), 1.0),
        (Some(u), None) => (up(u), u),
        (None, _) if reduce => (w.slot, v),
        (None, _) if w.mini => (up(v), v),
        (None, _) => (w.real.lerp(&w.slot, v), 1.0),
    }
}

/// A display and what Mission Control has on it.
pub(super) struct Screen {
    pub s: f32,
    /// Windows' text size, for the strip and the labels.
    pub z: f32,
    fonts: draw::Fonts,
    pub surf: Surface,
    pub bg: HWND,
    pub fg: HWND,
    pub row: HWND,
    pub visual: Option<(DesktopWindowTarget, SpriteVisual)>,
    pub entries: Vec<Entry>,
    /// Overlay window (monitor without its last row): screen origin and size.
    pub ox: i32,
    pub oy: i32,
    pub w: i32,
    pub h: i32,
    pub dock_top: Option<f32>,
    pub last_mouse: (i32, i32),
    // ---- the desktop strip on this display
    pub strip: Strip,
    /// The pointer is on it (the only desktop's + shows then).
    pub zone: bool,
    /// Windows per desktop, front first, as shares of the display.
    pub placed: Vec<(crate::system::spaces::Id, Rect)>,
    pub pics: Vec<(String, ID2D1Bitmap)>,
    pub pic_of: Vec<(crate::system::spaces::Id, String)>,
    // ---- App Exposé
    pub icon: Option<expose::Icon>,
    /// The hairline above the minimized windows (left, right, y).
    pub line: Option<(f32, f32, f32)>,
}

impl Screen {
    /// Its windows, hidden. `comp` = Composition draws the backdrop.
    pub unsafe fn create(g: &Gfx, comp: bool, s: f32) -> Result<Screen> {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            hCursor: arrow_cursor(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let fonts = draw::Fonts::new(g, s, 1.0)?;
        let surf = Surface::new(g, 1, 1)?;
        let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        // The backdrop is all Composition content: no redirection bitmap (nothing to paint).
        let bg_ex = base | WS_EX_NOACTIVATE | if comp { WS_EX_NOREDIRECTIONBITMAP } else { WINDOW_EX_STYLE(0) };
        let bg = CreateWindowExW(bg_ex, CLASS, w!("aroot Mission Control backdrop"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
        // The layer takes the keyboard (Esc, arrows, Return), so it can be activated.
        let made = CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("Mission Control"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)
            .and_then(|fg| CreateWindowExW(WS_EX_LAYERED | base | WS_EX_NOACTIVATE, CLASS, w!("aroot Mission Control edge"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None).map(|row| (fg, row)));
        let (fg, row) = match made {
            Ok(v) => v,
            Err(e) => {
                // (The windows it owns go with it.)
                let _ = DestroyWindow(bg);
                return Err(e);
            }
        };
        let _ = SetLayeredWindowAttributes(row, COLORREF(0), 0, LWA_ALPHA);
        for h in [bg, fg, row] {
            shell::exclude_from_peek(h);
        }
        Ok(Screen {
            s,
            z: 1.0,
            fonts,
            surf,
            bg,
            fg,
            row,
            visual: None,
            entries: Vec::new(),
            ox: 0,
            oy: 0,
            w: 1,
            h: 1,
            dock_top: None,
            last_mouse: (i32::MIN, i32::MIN),
            strip: Strip::new(1, 1.0, 1.0, 1.0),
            zone: false,
            placed: Vec::new(),
            pics: Vec::new(),
            pic_of: Vec::new(),
            icon: None,
            line: None,
        })
    }

    pub fn destroy(&self) {
        unsafe {
            for h in [self.fg, self.row, self.bg] {
                let _ = DestroyWindow(h);
            }
        }
    }

    pub fn owns(&self, h: HWND) -> bool {
        h == self.bg || h == self.fg || h == self.row
    }

    pub fn mon(&self) -> RECT {
        // (The overlay leaves out the monitor's last row.)
        RECT { left: self.ox, top: self.oy, right: self.ox + self.w, bottom: self.oy + self.h + 1 }
    }

    /// The labels' and the strip's scale.
    pub fn us(&self) -> f32 {
        self.s * self.z
    }

    /// Onto this display; nothing on it yet.
    pub fn settle(&mut self, g: &Gfx, comp: Option<&Compositor>, sp: &Space) {
        let m = sp.mon;
        // (The strip and the labels take at most what a small display leaves the windows.)
        let z = crate::ui::textsize::zoom(sp.s, crate::ui::textsize::size(&m), (900.0, 560.0));
        if (sp.s - self.s).abs() > 0.001 || (z - self.z).abs() > 0.001 {
            (self.s, self.z) = (sp.s, z);
            if let Ok(f) = draw::Fonts::new(g, sp.s, z) {
                self.fonts = f;
            }
        }
        // The monitor without its last row (`row` covers that).
        self.ox = m.left;
        self.oy = m.top;
        self.w = (m.right - m.left).max(1);
        self.h = (m.bottom - m.top - 1).max(1);
        self.dock_top = sp.dock.map(|d| (d.top - self.oy) as f32);
        self.icon = None;
        self.line = None;
        self.last_mouse = (i32::MIN, i32::MIN);
        self.visual = comp.and_then(|c| backdrop_visual(c, self.bg, self.w, self.h));
        unsafe {
            if self.visual.is_some() {
                let _ = SetWindowPos(self.bg, Some(HWND_TOPMOST), self.ox, self.oy, self.w, self.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            let _ = SetWindowPos(self.row, Some(HWND_TOPMOST), m.left, m.bottom - 1, self.w, 1, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }

    /// Above everything again (without a word about the focus).
    pub fn raise(&self) {
        for h in [self.bg, self.row, self.fg] {
            if h != self.bg || self.visual.is_some() {
                unsafe {
                    let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            }
        }
    }

    /// Everything off and given back.
    pub fn clear(&mut self) {
        self.drop_entries();
        unsafe {
            for h in [self.fg, self.row, self.bg] {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
        if let Some((target, _)) = self.visual.take() {
            let _ = target.Close();
        }
        self.surf.release();
        self.placed.clear();
        self.zone = false;
        self.icon = None;
        self.line = None;
    }

    pub fn tint(&self) -> f32 {
        if self.visual.is_some() {
            TINT
        } else {
            TINT_PLAIN
        }
    }

    /// The thumbnails given back.
    pub fn drop_entries(&mut self) {
        for e in self.entries.drain(..) {
            e.unregister();
        }
    }

    /// Thumbnails and slots for the windows of `wins` on this display: all shown ones, or with
    /// `app` (App Exposé) also the minimized ones when `minis` (they have no display of their own,
    /// so one display takes them). `shift`: the windows already here rearrange from where they are.
    pub fn load(&mut self, wins: &[Win], app: bool, minis: bool, shift: bool) {
        let m = self.mon();
        let mut old = std::mem::take(&mut self.entries);
        if !shift {
            old.drain(..).for_each(|e| e.unregister());
        }
        // Front first (`z_sorted`), and not on another desktop (cloaked: the Dock's list may be a
        // moment older than a switch).
        let order = crate::ui::dock::z_sorted(&wins.iter().map(|w| w.hwnd).collect::<Vec<_>>());
        let mut picked: Vec<(&Win, Option<RECT>)> = Vec::new();
        for h in order {
            let Some(w) = wins.iter().find(|w| w.hwnd == h) else { continue };
            if !unsafe { IsWindowVisible(h).as_bool() } || sysinfo::is_cloaked(h) {
                continue;
            }
            if unsafe { IsIconic(h).as_bool() } {
                if minis && app {
                    picked.push((w, None));
                }
            } else if let Some(fr) = frame_rect(h).filter(|f| centre_in(f, &m)) {
                picked.push((w, Some(fr)));
            }
            if picked.len() >= MAX_WINDOWS {
                break;
            }
        }
        // Back to front: the frontmost thumbnail is registered last (drawn on top).
        let mut entries: Vec<Entry> = Vec::new();
        for (w, fr) in picked.into_iter().rev() {
            let had = old.iter().position(|e| e.hwnd == w.hwnd).map(|i| old.remove(i));
            let thumb = match &had {
                Some(e) => e.thumb,
                None => match unsafe { DwmRegisterThumbnail(self.fg, w.hwnd) } {
                    Ok(t) => t,
                    Err(_) => continue,
                },
            };
            let Some(src) = source(w.hwnd, thumb) else {
                unsafe {
                    let _ = DwmUnregisterThumbnail(thumb);
                }
                continue;
            };
            let real = fr.map_or(Rect::default(), |f| self.local(&f));
            let mut title = w.title.trim().to_string();
            if title.is_empty() {
                title = w.app.clone();
            }
            entries.push(Entry { hwnd: w.hwnd, title, thumb, src, real, slot: real, radius: 0.0, mini: fr.is_none(), was: had.map(|e| e.slot), leaving: false });
        }
        self.entries = entries;
        self.arrange(app, shift);
        // What goes stays until it has faded out (after the others: their indexes stand).
        for mut e in old {
            e.was = Some(e.slot);
            e.leaving = true;
            self.entries.push(e);
        }
    }

    /// Slots for the windows here. `keep` = the hairline of the arrangement before still fades out.
    pub fn arrange(&mut self, app: bool, keep: bool) {
        let staying = |e: &&mut Entry| !e.leaving;
        let real: Vec<Rect> = self.entries.iter().filter(|e| !e.leaving && !e.mini).map(|e| e.real).collect();
        let minis: Vec<(f32, f32)> = self.entries.iter().filter(|e| !e.leaving && e.mini).map(|e| ((e.src.right - e.src.left) as f32, (e.src.bottom - e.src.top) as f32)).collect();
        let us = self.us();
        let top = if app { expose::HEAD_H * us } else { self.strip.bottom() };
        let (sl, p) = slots(&real, (self.w as f32, self.h as f32), us, top, self.dock_top);
        let mut line = None;
        let (sl, low) = if app {
            let plan = expose::plan(&real, &minis, p, us);
            line = plan.line;
            (plan.wins, plan.minis)
        } else {
            (sl, Vec::new())
        };
        let (mut a, mut b) = (sl.into_iter(), low.into_iter());
        let s = self.s;
        for e in self.entries.iter_mut().filter(staying) {
            let Some(slot) = (if e.mini { b.next() } else { a.next() }) else { continue };
            e.slot = slot;
            e.radius = if e.mini { WIN_RADIUS * s * (slot.w() / (e.src.right - e.src.left).max(1) as f32).min(1.0) } else { slot_radius(e.hwnd, &e.real, &slot, s) };
        }
        if app || !keep {
            self.line = line;
        }
    }

    /// A rect on screen, relative to the overlay.
    pub fn local(&self, r: &RECT) -> Rect {
        Rect::new((r.left - self.ox) as f32, (r.top - self.oy) as f32, (r.right - self.ox) as f32, (r.bottom - self.oy) as f32)
    }

    /// Relative to the overlay, on screen.
    pub fn global(&self, r: &Rect) -> Rect {
        r.moved(self.ox as f32, self.oy as f32)
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        let m = self.mon();
        x >= m.left && x < m.right && y >= m.top && y < m.bottom
    }

    pub fn in_strip(&self, x: i32, y: i32) -> bool {
        x >= 0 && x < self.w && y >= 0 && (y as f32) < self.strip.h
    }

    /// The top of the layer: the desktop strip and its messages, or the app's name.
    pub fn head(&self) -> RECT {
        let h = self.strip.bottom().max(expose::HEAD_H * self.us());
        RECT { left: 0, top: 0, right: self.w, bottom: (h.ceil() as i32).clamp(1, self.h) }
    }

    /// The part of the layer that shows `h` as chosen.
    pub fn around(&self, h: Hit) -> RECT {
        match h {
            Hit::Win(i) => match self.entries.get(i) {
                Some(e) => draw::hot_area(&e.slot, self.us(), (self.w, self.h)),
                None => RECT::default(),
            },
            _ => self.head(),
        }
    }

    /// Put the windows and the backdrop at `v` (`pose`).
    pub fn apply(&self, v: f32, u: Option<f32>, reduce: bool) {
        for e in &self.entries {
            let w = Way { real: e.real, slot: e.slot, mini: e.mini, was: e.was, leaving: e.leaving };
            let (r, op) = pose(&w, v, u, reduce, RISE * self.s);
            place_thumb(e.thumb, &e.src, &r, op);
        }
        let a = v.clamp(0.0, 1.0);
        if let Some((_, sprite)) = &self.visual {
            let _ = sprite.SetOpacity(a);
        }
        Surface::set_alpha(self.fg, (a * 255.0).round() as u8);
        unsafe {
            let _ = SetLayeredWindowAttributes(self.row, COLORREF(0), (a * self.tint() * 255.0).round() as u8, LWA_ALPHA);
        }
    }

    /// The rearrangement is over (or cut short at `u`): every window stands where it is now, what
    /// went is given back.
    pub fn stand(&mut self, u: f32, reduce: bool) {
        let rise = RISE * self.s;
        for e in self.entries.extract_if(.., |e| e.leaving) {
            e.unregister();
        }
        for e in &mut self.entries {
            if u < 1.0 {
                let w = Way { real: e.real, slot: e.slot, mini: e.mini, was: e.was, leaving: false };
                e.slot = pose(&w, 1.0, Some(u), reduce, rise).0;
            }
            e.was = None;
        }
    }

    /// The windows may have moved or changed their size since they were read (a drop on another
    /// display): frames and sources again.
    pub fn refresh(&mut self) {
        let m = self.mon();
        for i in 0..self.entries.len() {
            let h = self.entries[i].hwnd;
            if let Some(src) = source(h, self.entries[i].thumb) {
                self.entries[i].src = src;
            }
            if self.entries[i].mini || unsafe { IsIconic(h).as_bool() } {
                continue;
            }
            if let Some(f) = frame_rect(h).filter(|f| centre_in(f, &m)) {
                let real = self.local(&f);
                self.entries[i].real = real;
            }
        }
    }

    /// What the strip shows; `hover` = what is chosen on this display.
    fn strip_view<'a>(&'a self, sp: &'a spaces::Spaces, hover: Option<Hit>, note: Option<&'a str>) -> View<'a> {
        let state = State { strip: &self.strip, snap: &sp.snap, can: sp.can(), hover, aim: sp.aim, zone: self.zone, note };
        let m = self.mon();
        state.view(
            |i| {
                let id = sp.snap.list.get(i)?.id;
                let key = &self.pic_of.iter().find(|p| p.0 == id)?.1;
                self.pics.iter().find(|p| p.0 == *key).map(|p| &p.1)
            },
            |i| {
                if sp.snap.current_id() == sp.shown && sp.snap.current == Some(i) {
                    let abs = |r: &Rect| to_rect(&self.global(r));
                    return self.entries.iter().filter(|e| !e.mini).filter_map(|e| spaces::share(&abs(&e.real), &m)).collect();
                }
                let Some(id) = sp.snap.list.get(i).map(|d| d.id) else { return Vec::new() };
                self.placed.iter().rev().filter(|p| p.0 == id).map(|p| p.1).collect()
            },
        )
    }
}

impl Mission {
    /// Draw a display's layer and push it (at the current opacity): all of it, or only `part`. The
    /// selection shows only while open and at rest.
    pub(super) fn render(&mut self, k: usize, part: Option<RECT>) {
        let shift = (self.phase == Phase::Shift).then_some(self.u);
        // The head changes over half way: what was there out, what comes in.
        let (app, head) = match shift.filter(|_| self.heads) {
            Some(u) if u < 0.5 => (self.from_app.as_ref(), 1.0 - 2.0 * u),
            Some(u) => (self.app.as_ref(), 2.0 * u - 1.0),
            None => (self.app.as_ref(), 1.0),
        };
        let hover = self.hover.filter(|h| h.0 == k).map(|h| h.1);
        let resting = self.phase == Phase::Shown && self.open && self.drag.is_none();
        let alone = self.screens.iter().all(|c| c.entries.iter().all(|e| e.leaving));
        let note = self.sp.note.filter(|n| n.0 == k).map(|n| n.1);
        let alpha = (self.v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let exposing = self.app.is_some();
        let Some(sc) = self.screens.get_mut(k) else { return };
        let whole = (sc.surf.w, sc.surf.h) != (sc.w, sc.h);
        let part = part.filter(|r| !whole && r.right > r.left && r.bottom > r.top);
        let _ = sc.surf.resize(sc.w, sc.h);
        sc.surf.bind(part);
        let sc = &self.screens[k];
        let hot = match hover {
            Some(Hit::Win(i)) if resting => sc.entries.get(i).map(|e| draw::Hot { slot: e.slot, radius: e.radius, title: &e.title }),
            _ => None,
        };
        let view = match app {
            // (Every display the app has a window on names it, and the one in use. A message shows on
            // any of them.)
            Some(a) if k == 0 || !sc.entries.is_empty() || note.is_some() => draw::Head::App { name: &a.name, icon: sc.icon.as_ref(), note },
            Some(_) => draw::Head::None,
            None => draw::Head::Strip(sc.strip_view(&self.sp, hover, note)),
        };
        let scene = draw::Scene {
            w: sc.w as f32,
            h: sc.h as f32,
            s: sc.us(),
            look: draw::Look::new(&self.pal, sc.tint()),
            head: view,
            head_opacity: head,
            line: sc.line.map(|l| (l, shift.map_or(1.0, |u| if !self.heads { 1.0 } else if exposing { u } else { 1.0 - u }))),
            empty: alone && k == 0,
            hot,
            opacity: 1.0,
            clear: true,
        };
        let rt: &ID2D1RenderTarget = &sc.surf.rt;
        unsafe {
            rt.BeginDraw();
            draw::overlay(&self.gfx, rt, &sc.fonts, &scene);
            let _ = rt.EndDraw(None, None);
        }
        match part {
            Some(r) if sc.surf.present_rect(sc.fg, sc.ox, sc.oy, alpha, r) => {}
            _ => {
                sc.surf.present(sc.fg, sc.ox, sc.oy, alpha);
            }
        }
    }

    /// While the top changes: only that (and the hairline).
    pub(super) fn render_heads(&mut self) {
        for k in 0..self.screens.len() {
            let (head, line) = (self.screens[k].head(), self.screens[k].line);
            self.render(k, Some(head));
            if let Some((l, r, y)) = line {
                self.render(k, Some(RECT { left: l as i32, top: y as i32 - 2, right: r as i32, bottom: y as i32 + 4 }));
            }
        }
    }

    pub(super) fn render_all(&mut self) {
        for k in 0..self.screens.len() {
            self.render(k, None);
        }
    }

    /// Put everything at `v`.
    pub(super) fn apply(&mut self, v: f32) {
        self.v = v;
        let u = (self.phase == Phase::Shift).then_some(self.u);
        let reduce = Self::reduce();
        for sc in &self.screens {
            sc.apply(v, u, reduce);
        }
    }
}

/// Move a thumbnail (relative to the overlay it is on).
pub(super) fn place_thumb(t: isize, src: &RECT, r: &Rect, opacity: f32) {
    let props = DWM_THUMBNAIL_PROPERTIES {
        dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_RECTSOURCE | DWM_TNP_OPACITY | DWM_TNP_VISIBLE | DWM_TNP_SOURCECLIENTAREAONLY,
        rcDestination: to_rect(r),
        rcSource: *src,
        opacity: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
        fVisible: true.into(),
        fSourceClientAreaOnly: false.into(),
    };
    unsafe {
        let _ = DwmUpdateThumbnailProperties(t, &props);
    }
}

/// The visible part of a window in its thumbnail. None = there is nothing to show.
fn source(h: HWND, thumb: isize) -> Option<RECT> {
    match unsafe { DwmQueryThumbnailSourceSize(thumb) } {
        Ok(sz) if sz.cx > 4 && sz.cy > 4 => Some(crate::ui::preview::visible_source(h, sz)),
        _ => None,
    }
}

/// The blurred wallpaper on `bg` (DWM draws it; the host backdrop if that brush is missing, a
/// solid colour with transparency effects off).
fn backdrop_visual(comp: &Compositor, bg: HWND, w: i32, h: i32) -> Option<(DesktopWindowTarget, SpriteVisual)> {
    let interop: ICompositorDesktopInterop = comp.cast().ok()?;
    let target = unsafe { interop.CreateDesktopWindowTarget(bg, false) }.ok()?;
    let sprite = comp.CreateSpriteVisual().ok()?;
    let brush: CompositionBrush = if crate::ui::backdrop::solid() {
        comp.CreateColorBrushWithColor(windows::UI::Color { A: 0xFF, R: 0x1C, G: 0x1C, B: 0x1E }).ok()?.cast().ok()?
    } else {
        match comp.TryCreateBlurredWallpaperBackdropBrush() {
            Ok(b) => b.cast().ok()?,
            Err(_) => unsafe {
                let on: BOOL = TRUE;
                let _ = DwmSetWindowAttribute(bg, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as *const _, 4);
                comp.CreateHostBackdropBrush().ok()?.cast().ok()?
            },
        }
    };
    sprite.SetBrush(&brush).ok()?;
    sprite.SetSize(Vector2 { X: w as f32, Y: h as f32 }).ok()?;
    sprite.SetOpacity(0.0).ok()?;
    target.SetRoot(&sprite).ok()?;
    Some((target, sprite))
}

/// A window's visible frame on screen (without the invisible resize borders).
pub(super) fn frame_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32) }.ok()?;
    (r.right - r.left > 8 && r.bottom - r.top > 8).then_some(r)
}

/// The window counts as on the display its centre is on.
pub(super) fn centre_in(r: &RECT, m: &RECT) -> bool {
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    cx >= m.left && cx < m.right && cy >= m.top && cy < m.bottom
}

pub(super) fn to_rect(r: &Rect) -> RECT {
    RECT { left: r.l.round() as i32, top: r.t.round() as i32, right: r.r.round() as i32, bottom: r.b.round() as i32 }
}

/// The slots for windows at `real` (relative to the overlay), on an overlay `w` x `h` at scale
/// `s` (the labels' size), below `top`, with the Dock's top edge at `dock_top` (relative) when it
/// is there.
pub(super) fn slots(real: &[Rect], (w, h): (f32, f32), s: f32, top: f32, dock_top: Option<f32>) -> (Vec<Rect>, layout::Params) {
    let bottom = match dock_top {
        Some(t) => t - DOCK_GAP * s,
        None => h - BOTTOM * s,
    };
    let p = layout::Params { area: Rect::new(SIDE * s, top, w - SIDE * s, bottom.max(top + 120.0 * s)), gap_x: GAP_X * s, gap_y: GAP_Y * s };
    (layout::layout(real, &p), p)
}

/// Corner radius of a window's slot: the frame's (none when maximized) at the slot's scale.
fn slot_radius(h: HWND, real: &Rect, slot: &Rect, s: f32) -> f32 {
    if unsafe { IsZoomed(h).as_bool() } {
        return 0.0;
    }
    WIN_RADIUS * s * (slot.w() / real.w().max(1.0)).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn way() -> Way {
        Way { real: Rect::new(0.0, 0.0, 1000.0, 800.0), slot: Rect::new(400.0, 300.0, 800.0, 620.0), mini: false, was: None, leaving: false }
    }

    #[test]
    fn windows_travel_from_where_they_are() {
        let w = way();
        assert_eq!(pose(&w, 0.0, None, false, 40.0), (w.real, 1.0));
        assert_eq!(pose(&w, 1.0, None, false, 40.0), (w.slot, 1.0));
        // Reduce Motion: in place, only the opacity changes.
        assert_eq!(pose(&w, 0.3, None, true, 40.0), (w.slot, 0.3));
        // A minimized one has nowhere to come from: it rises into its place.
        let m = Way { mini: true, ..w };
        assert_eq!(pose(&m, 0.0, None, false, 40.0), (w.slot.moved(0.0, 40.0), 0.0));
        assert_eq!(pose(&m, 1.0, None, false, 40.0), (w.slot, 1.0));
    }

    #[test]
    fn a_rearrangement_ends_where_the_next_one_begins() {
        let was = Rect::new(10.0, 10.0, 210.0, 170.0);
        let stays = Way { was: Some(was), ..way() };
        assert_eq!(pose(&stays, 1.0, Some(0.0), false, 40.0), (was, 1.0));
        assert_eq!(pose(&stays, 1.0, Some(1.0), false, 40.0), (stays.slot, 1.0));
        let goes = Way { leaving: true, ..stays };
        assert_eq!(pose(&goes, 1.0, Some(0.0), false, 40.0), (was, 1.0));
        assert_eq!(pose(&goes, 1.0, Some(1.0), false, 40.0).1, 0.0);
        let joins = way();
        assert_eq!(pose(&joins, 1.0, Some(0.0), false, 40.0).1, 0.0);
        assert_eq!(pose(&joins, 1.0, Some(1.0), false, 40.0), (joins.slot, 1.0));
        // Reduce Motion: a window never travels, and one that keeps its place never blinks.
        for u in [0.0, 0.2, 0.5, 0.8, 1.0] {
            let (r, _) = pose(&stays, 1.0, Some(u), true, 40.0);
            assert!(r == was || r == stays.slot);
            assert_eq!(pose(&Way { was: Some(stays.slot), ..stays }, 1.0, Some(u), true, 40.0), (stays.slot, 1.0));
        }
    }
}
