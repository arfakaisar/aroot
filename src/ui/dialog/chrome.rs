//! What every dialog window shares: fonts and text, the window body and shadow, traffic lights, capsule buttons, the alert card, icons, and presenting the layered window.

use super::*;

pub(super) enum CardIcon {
    Glyph(char),
    App(String),
}

pub(super) fn current(rt: &ID2D1RenderTarget) -> Matrix3x2 {
    let mut m = Matrix3x2::identity();
    unsafe { rt.GetTransform(&mut m) };
    m
}

impl Dlg {
    pub(super) fn new(pal: Palette, s: f32, body: Body) -> Result<Dlg> {
        let gfx = shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = Fonts::new(&gfx, s)?;
        Ok(Dlg {
            gfx,
            surf,
            f,
            pal,
            s,
            w: 0.0,
            h: 0.0,
            m: (SHADOW * s).ceil(),
            body,
            fg: HWND::default(),
            host: None,
            gx: 0,
            gy: 0,
            mon: RECT::default(),
            shown: false,
            fade: None,
            active: true,
            kbd: false,
            focus: 0,
            hover: None,
            press: None,
            tracking: false,
            wheel: 0,
            hits: Vec::new(),
            bitmaps: HashMap::new(),
            wall_bmp: None,
        })
    }

    pub(super) fn set_scale(&mut self, s: f32) {
        if (s - self.s).abs() < 0.001 {
            return;
        }
        if let Ok(f) = Fonts::new(&self.gfx, s) {
            self.f = f;
            self.s = s;
            self.m = (SHADOW * s).ceil();
            self.bitmaps.clear();
            // Requests in flight are for the old size: ask again at the new one.
            if let Body::Force { pending, .. } = &mut self.body {
                pending.clear();
            }
            self.request_icons();
        }
    }

    pub(super) fn alert_like(&self) -> bool {
        matches!(self.body, Body::Alert { .. })
    }

    pub(super) fn text(&self, fmt: &IDWriteTextFormat, t: &str, w: f32) -> Option<Text> {
        let v: Vec<u16> = t.encode_utf16().collect();
        unsafe {
            let layout = self.gfx.dw.CreateTextLayout(&v, fmt, w.max(1.0), 100000.0).ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            Some(Text { layout, h: m.height })
        }
    }

    pub(super) fn icon_px(&self, dip: f32) -> i32 {
        (dip * self.s).round() as i32
    }

    /// Alert card layout for `title` / `info` at width `w` (pixels).
    pub(super) fn card(&self, title: &str, info: &str, info_tall: &str, w: f32) -> Card {
        let s = self.s;
        let pad = 18.0 * s;
        let mut y = 22.0 * s;
        let icon = rf(w / 2.0 - 32.0 * s, y, w / 2.0 + 32.0 * s, y + 64.0 * s);
        y += 64.0 * s + 12.0 * s;
        let tw = w - 2.0 * pad;
        let title = self.text(&self.f.title, title, tw).map(|t| {
            let ty = y;
            y += t.h;
            (t, ty)
        });
        y += 5.0 * s;
        // The countdown changes the text every second: reserve the taller of both wordings.
        let tall = self.text(&self.f.info, info_tall, tw).map(|t| t.h).unwrap_or(0.0);
        let info = self.text(&self.f.info, info, tw).map(|t| {
            let iy = y;
            y += t.h.max(tall);
            (t, iy)
        });
        y += 20.0 * s;
        let inset = 14.0 * s;
        let gap = 8.0 * s;
        let bw = (w - 2.0 * inset - gap) / 2.0;
        let b0 = rf(inset, y, inset + bw, y + BTN_H * s);
        let b1 = rf(inset + bw + gap, y, w - inset, y + BTN_H * s);
        y += BTN_H * s + inset;
        Card { w, h: y.ceil(), icon, title, info, b0, b1 }
    }

    /// Lay out, size the surface and draw. `backdrop` paints a stand-in wallpaper (PNG checks).
    pub(super) fn paint(&mut self, backdrop: bool) {
        let s = self.s;
        if matches!(self.body, Body::Aroot { .. }) {
            self.load_own_icon();
        }
        // Layout pass: the body size follows the content.
        let (w, h) = match &self.body {
            Body::Alert { exit, .. } => {
                let w = (ALERT_W * s).round();
                let c = self.card(exit.question(), &exit.info(self.secs()), &exit.info(COUNTDOWN), w);
                (w, c.h)
            }
            Body::About { info, .. } => (ABOUT_W * s, self.about_height(info.as_ref())),
            Body::Aroot { .. } => (ABOUT_W * s, self.aroot_height()),
            Body::Force { .. } => (FQ_W * s, self.force_height()),
        };
        self.w = w.round();
        self.h = h.round();
        let m = self.m;
        let _ = self.surf.resize((self.w + 2.0 * m) as i32, (self.h + 2.0 * m) as i32);
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let mut hits = Vec::new();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if self.pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(self.surf.w as f32, self.surf.h as f32), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32), &br);
                }
                // PNG checks: the DWM face is simulated over the backdrop's middle colour.
                set_sim_backdrop(Some(col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)));
            }
            rt.SetTransform(&Matrix3x2::translation(m, m));
            if let Ok(brush) = rt.CreateSolidColorBrush(&self.pal.text, None) {
                match &self.body {
                    Body::Alert { .. } => self.draw_alert(&rt, &brush, &mut hits),
                    Body::About { .. } => self.draw_about(&rt, &brush, &mut hits),
                    Body::Aroot { .. } => self.draw_aroot(&rt, &brush, &mut hits),
                    Body::Force { .. } => self.draw_force(&rt, &brush, &mut hits),
                }
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        self.hits = hits;
    }

    /// Window background (macOS windowBackgroundColor), or the contrast theme's.
    pub(super) fn window_bg(&self) -> D2D1_COLOR_F {
        if self.pal.hc {
            return self.pal.opaque.unwrap_or(self.pal.glass);
        }
        if self.pal.dark {
            col(0.157, 0.157, 0.165, 1.0)
        } else {
            col(0.937, 0.937, 0.945, 1.0)
        }
    }

    pub(super) unsafe fn shadow(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, radius: f32) {
        if self.pal.hc {
            return;
        }
        let s = self.s;
        let strength = if self.pal.dark { 1.5 } else { 1.0 };
        let Some(out) = self.gfx.outside(r, radius, self.m) else { return };
        with_clip(rt, &out, || {
            let n = 12;
            for i in 0..n {
                let k = i as f32 / n as f32;
                let d = (2.0 + i as f32 * 2.7) * s;
                brush.SetColor(&col(0.0, 0.0, 0.0, strength * 0.042 * (1.0 - k) * (1.0 - k)));
                rt.FillRoundedRectangle(&rr(r.left - d, r.top - d * 0.45 + 9.0 * s, r.right + d, r.bottom + d + 9.0 * s, radius + d), brush);
            }
            // Contact shadow: a crisp edge right at the body.
            brush.SetColor(&col(0.0, 0.0, 0.0, strength * 0.16));
            rt.FillRoundedRectangle(&rr(r.left - 0.5 * s, r.top - 0.3 * s, r.right + 0.5 * s, r.bottom + 0.8 * s, radius + 0.5 * s), brush);
        });
    }

    /// Opaque window body with its edge (About, Force Quit).
    pub(super) unsafe fn window_body(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let r = rf(0.0, 0.0, self.w, self.h);
        let radius = WIN_R * self.s;
        self.shadow(rt, brush, r, radius);
        brush.SetColor(&self.window_bg());
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, radius), brush);
        // 1 px edge: light outer line, and a faint inner highlight in dark mode (macOS).
        let i = 0.5;
        if self.pal.hc {
            brush.SetColor(&self.pal.text);
        } else {
            brush.SetColor(&if self.pal.dark { col(1.0, 1.0, 1.0, 0.13) } else { col(0.0, 0.0, 0.0, 0.10) });
        }
        rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, radius - i), brush, 1.0, None);
    }

    /// The three window buttons at the top left: close works, minimize and zoom are dimmed
    /// (macOS About / Force Quit). Gray while the window is inactive.
    pub(super) unsafe fn traffic_lights(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        let r = 6.0 * s;
        let cy = TITLE_H * s / 2.0;
        let gray = if self.pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.12) };
        for k in 0..3 {
            let cx = (20.0 + 20.0 * k as f32) * s;
            let e = D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
            let close = k == 0;
            let lit = close && (self.active || self.hover == Some(Hit::Close));
            brush.SetColor(&if lit { RED_LIGHT } else { gray });
            rt.FillEllipse(&e, brush);
            if lit {
                brush.SetColor(&col(0.0, 0.0, 0.0, 0.12));
                rt.DrawEllipse(&D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r - 0.25, radiusY: r - 0.25 }, brush, 0.5 * s, None);
            }
            if close {
                if self.hover == Some(Hit::Close) || self.press == Some(Hit::Close) {
                    let x = 2.6 * s;
                    brush.SetColor(&col(0.30, 0.0, 0.0, if self.press == Some(Hit::Close) { 0.85 } else { 0.62 }));
                    rt.DrawLine(pt(cx - x, cy - x), pt(cx + x, cy + x), brush, 1.2 * s, &self.gfx.round);
                    rt.DrawLine(pt(cx - x, cy + x), pt(cx + x, cy - x), brush, 1.2 * s, &self.gfx.round);
                }
                hits.push((Hit::Close, rf(cx - 10.0 * s, cy - 10.0 * s, cx + 10.0 * s, cy + 10.0 * s)));
            }
        }
    }

    /// Capsule push button (macOS Tahoe). `Default` = accent fill while the window is active.
    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn button(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hit: Hit, r: D2D_RECT_F, label: &str, look: Look, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let s = self.s;
        let h = r.bottom - r.top;
        let pressed = self.press == Some(hit) && self.hover == Some(hit);
        let pal = &self.pal;
        let prominent = matches!(look, Look::Default) && (self.active || self.alert_like());
        let text = wg::button::draw_capsule(rt, brush, &r, prominent, !matches!(look, Look::Disabled), pressed, pal, s);
        // Keyboard focus ring (after Tab).
        if self.kbd && matches!(hit, Hit::Btn(b) if b == self.focus) {
            wg::focus_ring(rt, brush, &r, h / 2.0, pal, s);
        }
        if let Some(t) = self.text(&self.f.btn, label, r.right - r.left) {
            brush.SetColor(&text);
            rt.DrawTextLayout(pt(r.left, (r.top + (h - t.h) / 2.0).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if !matches!(look, Look::Disabled) {
            hits.push((hit, r));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) unsafe fn draw_card(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, c: &Card, ox: f32, oy: f32, (cancel, verb): (&str, &str), icon: CardIcon, hits: &mut Vec<(Hit, D2D_RECT_F)>, ids: (u8, u8)) {
        let off = |r: D2D_RECT_F| rf(r.left + ox, r.top + oy, r.right + ox, r.bottom + oy);
        match icon {
            CardIcon::Glyph(g) => self.system_icon(rt, brush, off(c.icon), g),
            CardIcon::App(src) => self.app_icon(rt, brush, &src, off(c.icon), 64.0),
        }
        let pad = 18.0 * self.s;
        if let Some((t, y)) = &c.title {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(ox + pad, (oy + y).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        if let Some((t, y)) = &c.info {
            brush.SetColor(&self.pal.text);
            rt.DrawTextLayout(pt(ox + pad, (oy + y).round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
        }
        self.button(rt, brush, Hit::Btn(ids.0), off(c.b0), cancel, Look::Normal, hits);
        self.button(rt, brush, Hit::Btn(ids.1), off(c.b1), verb, Look::Default, hits);
    }

    pub(super) unsafe fn app_icon(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, src: &str, r: D2D_RECT_F, dip: f32) {
        let px = self.icon_px(dip);
        match self.bitmaps.get(&(src.to_string(), px)) {
            Some(Some(b)) => {
                rt.DrawBitmap(b, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
            _ => {
                // Generic app: a rounded tile with a window glyph.
                let s = self.s;
                let w = r.right - r.left;
                let i = w * 0.08;
                brush.SetColor(&if self.pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.10) });
                rt.FillRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, w * 0.2), brush);
                brush.SetColor(&self.pal.text2);
                let k = w * 0.26;
                let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                rt.DrawRoundedRectangle(&rr(cx - k, cy - k * 0.8, cx + k, cy + k * 0.8, w * 0.05), brush, (w * 0.05).max(s), None);
            }
        }
    }

    // ------------------------------------------------------------ window side

    pub(super) fn request_icons(&mut self) {
        let px = (self.icon_px(20.0), self.icon_px(64.0));
        let Body::Force { rows, loader, pending, .. } = &mut self.body else { return };
        let Some(loader) = loader else { return };
        for r in rows.iter() {
            if r.icon.is_empty() || pending.contains(&r.icon) || self.bitmaps.contains_key(&(r.icon.clone(), px.0)) {
                continue;
            }
            pending.push(r.icon.clone());
            loader.request(&r.icon, vec![px.0, px.1]);
        }
    }

    pub(super) fn take_icons(&mut self) {
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        let Body::Force { loader, pending, .. } = &mut self.body else { return };
        let Some(loader) = loader else { return };
        for r in loader.drain() {
            pending.retain(|p| *p != r.req);
            for (sz, px) in r.px {
                let b = px.and_then(|p| icons::to_bitmap(&rt, &p));
                self.bitmaps.insert((r.req.clone(), sz), b);
            }
        }
    }

    /// The place of a dialog that opens: centred, a little above the middle (`paint` first).
    pub(super) fn center(&mut self) {
        let mw = self.mon.right - self.mon.left;
        let mh = self.mon.bottom - self.mon.top;
        self.gx = self.mon.left + ((mw as f32 - self.w) / 2.0).round() as i32;
        let share = if self.alert_like() { 0.28 } else { 0.30 };
        self.gy = (self.mon.top + ((mh as f32 - self.h) * share).round() as i32).max(self.mon.top + (40.0 * self.s) as i32);
    }

    /// Lay out and draw, then place the window (centred the first time).
    pub(super) fn start(&mut self, center: bool) {
        self.paint(false);
        if center {
            self.center();
        }
        self.shown = true;
        self.fade = Some(Instant::now());
        self.present();
        unsafe {
            SetTimer(Some(self.fg), TIMER_FADE, 8, None);
        }
        match &self.body {
            Body::Alert { .. } => self.arm_countdown(),
            Body::Force { .. } => unsafe {
                SetTimer(Some(self.fg), TIMER_HUNG, 2000, None);
            },
            _ => {}
        }
    }

    pub(super) fn present(&mut self) {
        let (a, _) = fade_alpha(self.fade);
        let m = self.m as i32;
        self.surf.present(self.fg, self.gx - m, self.gy - m, (a * 255.0).round() as u8);
        let (gx, gy, w, h) = (self.gx, self.gy, self.w as i32, self.h as i32);
        let radius = ALERT_R * self.s;
        if let Some((host, _)) = &mut self.host {
            host.place(gx, gy, w, h, radius, true);
            host.set_opacity(a);
            unsafe {
                // `place` raises the blur window: put the content back above it.
                let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
            }
        }
    }

    /// A fade step: only the window's opacity changes, the pixels it has stay (no DIB copy).
    pub(super) fn present_alpha(&mut self) {
        let (a, _) = fade_alpha(self.fade);
        Surface::set_alpha(self.fg, (a * 255.0).round() as u8);
        if let Some((host, _)) = &mut self.host {
            host.set_opacity(a);
        }
    }

    pub(super) fn redraw(&mut self) {
        self.paint(false);
        self.present();
    }

    pub(super) fn destroy(mut self) {
        unsafe {
            for t in [TIMER_FADE, TIMER_COUNT, TIMER_HUNG, TIMER_SPIN] {
                let _ = KillTimer(Some(self.fg), t);
            }
        }
        let bg = self.host.take().map(|(h, bg)| {
            drop(h);
            bg
        });
        let fg = self.fg;
        drop(self);
        unsafe {
            let _ = DestroyWindow(fg);
            if let Some(bg) = bg {
                let _ = DestroyWindow(bg);
            }
        }
        // About's data that came for this window (closed before it was taken) goes with it.
        forget_about_data(fg);
    }
}
