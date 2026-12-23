//! Drawing the panels: fonts, the frame (glass, bloom, cross-fade) and every element.

use super::*;

impl Panel {
    // ------------------------------------------------------------ render

    pub(super) fn ensure_fonts(&mut self, g: &Gfx) {
        if (self.font_scale - self.s).abs() < 0.001 && !self.fonts.is_empty() {
            return;
        }
        self.font_scale = self.s;
        self.fonts.clear();
        self.glyphs.clear();
        let s = self.s;
        // HIG macOS type ramp: Title 15 Semibold, Body 13, Body Semibold 13, Callout 12,
        // Caption 11 Semibold, Caption 11 (Segoe UI Variable in the matching optical size).
        let specs = [
            (15.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (13.0, DWRITE_FONT_WEIGHT_NORMAL),
            (13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (12.0, DWRITE_FONT_WEIGHT_NORMAL),
            (11.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            (11.0, DWRITE_FONT_WEIGHT_NORMAL),
        ];
        for (size, weight) in specs {
            for a in [DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_CENTER] {
                // Every slot is filled (a fallback family if the variable font is missing), so
                // the index math in `font()` never points at the wrong style.
                let f = g.text_format_scaled(size * s, s, weight).or_else(|_| g.text_format(size * s, weight));
                if let Ok(f) = f {
                    unsafe {
                        let _ = f.SetTextAlignment(a);
                        // Truncate with "…" (HIG), never mid-letter.
                        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
                        let sign = g.dw.CreateEllipsisTrimmingSign(&f).ok();
                        let _ = f.SetTrimming(&trim, sign.as_ref());
                    }
                    self.fonts.push(f);
                }
            }
        }
    }

    pub(super) fn font(&self, f: Font, a: Align) -> Option<&IDWriteTextFormat> {
        let base = match f {
            Font::Title => 0,
            Font::Body => 1,
            Font::BodyBold => 2,
            Font::Small => 3,
            Font::SmallBold => 4,
            Font::Tiny => 5,
        };
        let k = match a {
            Align::Left => 0,
            Align::Right => 1,
            Align::Center => 2,
        };
        self.fonts.get(base * 3 + k)
    }

    pub(super) fn glyph_font(&mut self, g: &Gfx, size: f32) -> Option<IDWriteTextFormat> {
        let key = (size * 10.0) as u32;
        if let Some((_, f)) = self.glyphs.iter().find(|(k, _)| *k == key) {
            return Some(f.clone());
        }
        let f = g.icon_format(size).ok()?;
        self.glyphs.push((key, f.clone()));
        Some(f)
    }

    /// The artwork of the current track as a Direct2D bitmap (made once per track).
    pub(super) fn ensure_art(&mut self) {
        let want = self.media.as_ref().and_then(|m| m.art.as_ref()).map(|a| (std::sync::Arc::as_ptr(&a.px) as usize, a.clone()));
        match want {
            None => self.art_bmp = None,
            Some((key, a)) => {
                if self.art_bmp.as_ref().map(|b| b.0) != Some(key) {
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let size = D2D_SIZE_U { width: a.size, height: a.size };
                    self.art_bmp = unsafe { self.surf.rt.CreateBitmap(size, Some(a.px.as_ptr() as *const _), a.size * 4, &props) }.ok().map(|b| (key, b));
                }
            }
        }
    }

    pub fn render(&mut self, g: &Gfx, pal: &Palette) {
        if self.kind.is_none() {
            return;
        }
        crate::ui::motion::prof_phase(crate::ui::motion::PH_RENDER, || self.render_inner(g, pal));
    }

    pub(super) fn render_inner(&mut self, g: &Gfx, pal: &Palette) {
        let rebuilt = self.fonts.is_empty() || (self.font_scale - self.s).abs() >= 0.001;
        self.ensure_fonts(g);
        self.ensure_art();
        let s = self.s;
        let m = self.margin;
        if rebuilt {
            // (`relayout` makes them; a new scale drops them.)
            self.ensure_glyphs(g);
        }
        self.spin_drawn = self.spin_now().0;
        if self.brush.is_none() {
            self.brush = unsafe { self.surf.rt.CreateSolidColorBrush(&pal.text, None) }.ok();
        }
        if self.fx_pending() {
            // A hover, press or state change: the app runs frames for the micro-animation.
            self.anim_kick = true;
        }
        let rt: &ID2D1RenderTarget = &self.surf.rt;
        let tiled = self.tiled();
        let on_tiles = pal.on_tiles();
        let pal = if tiled { &on_tiles } else { pal };
        let rad = panel_radius(self.kind) * s;
        let glass = self.glass_now();
        // Content follows the bloom (scaled around the same origin as the glass).
        let bloom = match self.bloom_k() {
            Some((k, ox, oy)) => Matrix3x2::scale_around(k, k, pt(ox, oy)),
            None => Matrix3x2::identity(),
        };
        unsafe {
            rt.BeginDraw();
            rt.SetTransform(&Matrix3x2::identity());
            rt.Clear(Some(&self.shot_bg.unwrap_or(col(0.0, 0.0, 0.0, 0.0))));
            let Some(brush) = self.brush.clone() else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            if tiled {
                // Between the modules a click still belongs to the panel.
                brush.SetColor(&col(0.0, 0.0, 0.0, 2.0 / 255.0));
                rt.FillRectangle(&glass, &brush);
            } else {
                draw_glass(g, rt, glass, rad, s, pal, pal.text_glass(false), true);
            }
            // While the view changes, content is clipped to the (moving) glass.
            let clip = if self.hanim.is_some() || self.xfade.is_some() { g.rounded(glass, rad) } else { None };
            // The views are drawn inside the glass: their layers need no more room than it.
            let bounds = rf(glass.left - 1.0, glass.top - 1.0, glass.right + 1.0, glass.bottom + 1.0);
            match &self.xfade {
                Some((t, prev, dir)) => {
                    let e = Self::anim_t(*t);
                    let slide = 18.0 * s;
                    // Old view out in the first half, new view in from a quarter on: little overlap.
                    let raw = t.elapsed().as_secs_f32() / VIEW_ANIM_SECS;
                    let (a_old, a_new) = (1.0 - ease_out(raw * 2.0), ease_out((raw - 0.25) / 0.75));
                    with_layer(rt, clip.as_ref(), bounds, a_old, || {
                        rt.SetTransform(&(Matrix3x2::translation(m - dir * slide * e, m) * bloom));
                        self.draw_els(g, rt, &brush, pal, prev, false);
                    });
                    with_layer(rt, clip.as_ref(), bounds, a_new, || {
                        rt.SetTransform(&(Matrix3x2::translation(m + dir * slide * (1.0 - e), m) * bloom));
                        self.draw_els(g, rt, &brush, pal, &self.els, true);
                    });
                }
                None if self.bloom.is_some() && clip.is_none() => {
                    if self.bloom_bmp.is_none() {
                        let size = D2D_SIZE_F { width: self.surf.w as f32, height: self.surf.h as f32 };
                        let bmp = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE).ok().and_then(|brt| {
                            brt.BeginDraw();
                            brt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
                            brt.SetTransform(&Matrix3x2::translation(m, m));
                            self.draw_els(g, &brt, &brush, pal, &self.els, true);
                            brt.EndDraw(None, None).ok()?;
                            brt.GetBitmap().ok()
                        });
                        self.bloom_bmp = bmp;
                    }
                    match &self.bloom_bmp {
                        Some(b) => {
                            rt.SetTransform(&bloom);
                            rt.DrawBitmap(b, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        }
                        None => {
                            rt.SetTransform(&(Matrix3x2::translation(m, m) * bloom));
                            self.draw_els(g, rt, &brush, pal, &self.els, true);
                        }
                    }
                }
                None => with_layer(rt, clip.as_ref(), bounds, 1.0, || {
                    rt.SetTransform(&(Matrix3x2::translation(m, m) * bloom));
                    self.draw_els(g, rt, &brush, pal, &self.els, true);
                }),
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        // Icons no longer listed go.
        self.nc_icons.sweep();
        if !self.offscreen {
            let (a, _) = self.fade_now();
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        }
    }

    /// Draw elements in panel coordinates (the caller sets the transform). `live` = the current
    /// view (hover, press and the focus ring); a view fading out is drawn without them.
    pub(super) unsafe fn draw_els(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, els: &[El], live: bool) {
        let s = self.s;
        let glyph = |ch: char, r: &D2D_RECT_F, size: f32, c: D2D1_COLOR_F| {
            let key = (size * 10.0) as u32;
            if let Some((_, f)) = self.glyphs.iter().find(|(k, _)| *k == key) {
                brush.SetColor(&c);
                let mut buf = [0u16; 2];
                let t = ch.encode_utf16(&mut buf);
                rt.DrawText(t, f, r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        };
        let hot = |id: u32| live && id != 0 && (self.hover == Some(id) || (self.pressed == Some(id) && self.drag.is_none()));
        // Animated amounts (live view only; a view fading out shows its controls at rest).
        let fx = |id: u32| if live { self.fx(id).copied() } else { None };
        let hov = |id: u32| fx(id).map(|f| f.hover.max(f.press).clamp(0.0, 1.0)).unwrap_or(if hot(id) { 1.0 } else { 0.0 });
        let press = |id: u32| fx(id).map(|f| f.press.clamp(-0.3, 1.0)).unwrap_or(0.0);
        let held = |id: u32| fx(id).map(|f| f.press.clamp(0.0, 1.0)).unwrap_or(if live && id != 0 && self.pressed == Some(id) { 1.0 } else { 0.0 });
        let mut tf = Matrix3x2::default();
        rt.GetTransform(&mut tf);
        // Press feedback: the control shrinks a little around its centre and springs back.
        let pushed = |r: &D2D_RECT_F, k: f32| {
            if k.abs() > 0.0005 {
                rt.SetTransform(&wg::scaled_at(&tf, 1.0 - k, (r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0));
            }
        };
        let tiled = live && self.tiled();
        let mut list = None;
        for e in els {
            match e {
                El::List(a) => {
                    list = Some((a, self.list_clip(rt, a)));
                }
                El::ListEnd => {
                    if let Some((a, layer)) = list.take() {
                        if layer {
                            rt.PopLayer();
                        } else {
                            rt.PopAxisAlignedClip();
                        }
                        if live {
                            self.draw_list_bar(rt, brush, pal, a);
                        }
                    }
                }
                // (Its glass is the shader's: only the dark line outside its sides is drawn here.)
                El::Card(r) if tiled => side_line(g, rt, *r, super::anim::TILE_RADIUS * s, s, side_dark(Glass::Clear, true)),
                El::Pill(r) if tiled => side_line(g, rt, *r, (r.bottom - r.top) / 2.0, s, side_dark(Glass::Clear, true)),
                El::Card(r) | El::Pill(r) => platter(g, rt, brush, *r, crate::ui::radii::CARD * s, s, pal),
                El::Art(r) => {
                    // (The Now Playing view's large one lies on the panel like a sleeve.)
                    let large = r.bottom - r.top > 100.0 * s;
                    let rad = if large { 14.0 } else { 8.0 } * s;
                    if large && !pal.hc && self.art_bmp.is_some() {
                        soft_shadow(rt, brush, *r, rad, s, if pal.dark { 1.0 } else { 0.7 }, 5.0 * s);
                    }
                    match (&self.art_bmp, g.rounded(*r, rad)) {
                        (Some((_, bmp)), Some(geom)) => with_clip(rt, &geom, || {
                            rt.DrawBitmap(bmp, Some(r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                        }),
                        _ => {
                            brush.SetColor(&pal.control);
                            rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
                            glyph(G_MUSIC, r, (r.bottom - r.top) * 0.42, pal.text2);
                        }
                    }
                }
                El::Scrub { r, len, pos, id } => {
                    let k = if live && *id != 0 && self.drag == Some(*id) { 1.0 } else { hov(*id) };
                    self.draw_scrub(rt, brush, pal, r, (*len, *pos), k);
                }
                El::Tint { r, c } => self.draw_tint(g, rt, pal, r, *c),
                El::Badge { r, kind, id } => {
                    pushed(r, 0.08 * press(*id));
                    draw_badge(rt, brush, pal, r, *kind, hov(*id), s);
                    rt.SetTransform(&tf);
                }
                El::Slot(r) if pal.hc => frame(rt, brush, r, pal.text, s),
                El::Slot(r) => {
                    brush.SetColor(&with_a(pal.hover, pal.hover.a * 0.8));
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, crate::ui::radii::CARD * s), brush);
                }
                El::Lift(r) => {
                    // Modules are see-through: held over others, one needs a ground of its own.
                    let rad = crate::ui::radii::CARD * s;
                    if !pal.hc {
                        soft_shadow(rt, brush, *r, rad, s, 1.6, 6.0 * s);
                    }
                    brush.SetColor(&pal.opaque.unwrap_or(if pal.dark { col(0.20, 0.21, 0.24, 0.94) } else { col(0.90, 0.92, 0.95, 0.94) }));
                    match g.glass_shape(*r, rad) {
                        Some(shape) => rt.FillGeometry(&shape, brush, None),
                        None => rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush),
                    }
                }
                // A whole module in Edit Controls: the highlight lies over its picture, and a contrast
                // theme's solid one would hide it.
                El::Row { r, id } if pal.hc && modules::is_module(*id) => {
                    if hov(*id) > 0.5 {
                        frame(rt, brush, r, pal.accent, s);
                    }
                }
                El::Row { r, id } => {
                    let a = hov(*id);
                    if a > 0.003 {
                        // Held: about twice the hover.
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * (a + held(*id))));
                        // Edit Controls' modules are whole cards (their corners).
                        let rad = if modules::is_module(*id) {
                            crate::ui::radii::CARD
                        } else if panel_radius(self.kind) <= crate::ui::radii::MENU {
                            crate::ui::radii::MENU_ITEM
                        } else {
                            crate::ui::radii::POPOVER_ROW
                        };
                        let (w, h) = (r.right - r.left, r.bottom - r.top);
                        let rad = if !tiled {
                            rad * s
                        } else if w > h * 1.3 {
                            h / 2.0
                        } else {
                            (super::anim::TILE_RADIUS - 3.0) * s
                        };
                        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
                    }
                }
                El::Text { r, t, f, dim, a, lay, .. } => {
                    brush.SetColor(if *dim { &pal.text2 } else { &pal.text });
                    match lay {
                        Some(l) => rt.DrawTextLayout(pt(r.left, r.top), l, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP),
                        None => {
                            if let Some(fmt) = self.font(*f, *a) {
                                draw_str(rt, t, fmt, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                            }
                        }
                    }
                }
                El::Glyph { r, ch, size, dim } => glyph(*ch, r, *size, if *dim { pal.text2 } else { pal.text }),
                El::Dismiss { r, row, id } => {
                    // (Also with the keyboard on the card.)
                    let focus = live && (self.kbd_focus == Some(*row) || self.kbd_focus == Some(*id));
                    let a = hov(*row).max(hov(*id)).max(focus as u8 as f32);
                    if a > 0.003 {
                        let c = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                        crate::ui::notify::draw_close(rt, brush, pal, c, (r.right - r.left) / 2.0, s, hov(*id) > 0.5, a);
                    }
                }
                El::Circle { r, ch, on, flat, wifi, id, pending } => {
                    let d = r.bottom - r.top;
                    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                    let ell = D2D1_ELLIPSE { point: c, radiusX: d / 2.0, radiusY: d / 2.0 };
                    // On/off cross-fades (the accent fills in); a press dips the button.
                    let k_on = fx(*id).map(|f| f.on.clamp(0.0, 1.0)).unwrap_or(if *on { 1.0 } else { 0.0 });
                    pushed(r, 0.08 * press(*id));
                    if !*flat && k_on < 0.999 {
                        // Off: a small glass bead (macOS 26), the symbol in the label colour.
                        glass_bead(rt, brush, c, d / 2.0, s, pal, 1.0 - k_on);
                    }
                    if k_on > 0.001 {
                        // Focus is on in its own colour (macOS: Do Not Disturb's indigo).
                        let base = match *ch {
                            _ if pal.hc => pal.accent,
                            G_MOON => indigo(pal),
                            // (A muted microphone is something to notice.)
                            modules::G_MIC_OFF => pal.red,
                            _ => pal.accent,
                        };
                        // Pending = the switch was asked for but not confirmed yet: half strength.
                        let acc = if *pending { with_a(base, 0.5) } else { base };
                        brush.SetColor(&with_a(acc, acc.a * k_on));
                        rt.FillEllipse(&ell, brush);
                    }
                    let a = hov(*id);
                    if a > 0.003 {
                        brush.SetColor(&with_a(pal.hover, pal.hover.a * a));
                        rt.FillEllipse(&ell, brush);
                    }
                    let off = if *pending { pal.text2 } else { pal.text };
                    let fc = mix(off, pal.on_accent, k_on);
                    match wifi {
                        Some(bars) => {
                            brush.SetColor(&fc);
                            bar::draw_wifi(rt, brush, g, c.X, c.Y - d * 0.06, s * d / (34.0 * s), *bars, fc);
                        }
                        None if matches!(*ch, G_PREV | G_PLAY | G_PAUSE | G_NEXT) => {
                            // (Dimmed: the player doesn't take it now.)
                            brush.SetColor(if *pending { &pal.text3 } else { &fc });
                            transport(rt, brush, g, *ch, c, d * 0.36);
                        }
                        None => glyph(*ch, r, d * 0.46, fc),
                    }
                    rt.SetTransform(&tf);
                }
                El::Switch { r, on, id, pending } => {
                    // The knob travels on a spring; held, it lifts into a clear glass capsule.
                    let f = fx(*id);
                    let st = wg::switch::State {
                        on: f.map(|f| f.on).unwrap_or(if *on { 1.0 } else { 0.0 }),
                        press: f.map(|f| f.press.clamp(0.0, 1.0)).unwrap_or(0.0),
                        pending: *pending,
                        enabled: true,
                    };
                    wg::switch::draw(rt, brush, r, st, pal, s);
                }
                El::Slider { r, v, ch, id, dim } => {
                    let f = fx(*id);
                    // The shown level glides to a new value (keys, media keys, another app);
                    // under the pointer it is the pointer.
                    let st = slider::Module { shown: v.map(|v| f.map(|f| f.val).unwrap_or(v)), press: f.map(|f| f.press).unwrap_or(0.0), dim: *dim };
                    slider::draw_module(rt, brush, g, r, &st, &|gr, size, c| glyph(*ch, gr, size, c), &tf, pal, s);
                }
                El::Seg { r, labels, sel, id } => {
                    // The selection slides to the new segment.
                    let at = sel.map(|i| fx(*id).map(|f| f.val).filter(|v| *v >= 0.0).unwrap_or(i as f32));
                    let fmt = self.font(Font::Small, Align::Center);
                    let label = |t: &str, lr: &D2D_RECT_F| {
                        if let Some(fmt) = fmt {
                            brush.SetColor(&pal.text);
                            draw_str(rt, t, fmt, lr, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        }
                    };
                    wg::segmented::draw_capsule(rt, brush, r, labels, at, &label, pal, s);
                }
                El::Sep(l, r, y) => {
                    brush.SetColor(&pal.separator);
                    let y = y.round() + 0.5;
                    rt.DrawLine(pt(*l, y), pt(*r, y), brush, 1.0, None);
                }
                El::Day { r, n, today, mark, dim, sel } => {
                    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0 - 1.0 * s);
                    let rad = ((r.right - r.left).min(r.bottom - r.top) / 2.0 - 2.5 * s).max(4.0);
                    if *today {
                        brush.SetColor(if pal.hc { &pal.accent } else { &pal.red });
                        rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: rad, radiusY: rad }, brush);
                    }
                    if *sel && !*today {
                        brush.SetColor(if pal.hc { &pal.accent } else { &pal.red });
                        let k = rad - 0.75 * s;
                        rt.DrawEllipse(&D2D1_ELLIPSE { point: c, radiusX: k, radiusY: k }, brush, 1.5 * s, None);
                    }
                    let tc = if *today {
                        pal.on_accent
                    } else if *dim {
                        pal.text3
                    } else {
                        pal.text
                    };
                    let f = if *today { Font::BodyBold } else { Font::Body };
                    if let Some(fmt) = self.font(f, Align::Center) {
                        brush.SetColor(&tc);
                        // The day number without a String.
                        let (mut buf, mut k, mut x) = ([0u16; 10], 10, *n);
                        loop {
                            k -= 1;
                            buf[k] = b'0' as u16 + (x % 10) as u16;
                            x /= 10;
                            if x == 0 || k == 0 {
                                break;
                            }
                        }
                        let tr = rf(r.left, c.Y - rad, r.right, c.Y + rad);
                        rt.DrawText(&buf[k..], fmt, &tr, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                    if *mark {
                        let dr = 2.2 * s;
                        brush.SetColor(&if *today { pal.on_accent } else { pal.orange });
                        rt.FillEllipse(&D2D1_ELLIPSE { point: pt(c.X, c.Y + rad - 3.0 * s), radiusX: dr, radiusY: dr }, brush);
                    }
                }
                El::Mark(r) => {
                    brush.SetColor(if pal.hc { &pal.text } else { &pal.red });
                    let w = r.right - r.left;
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, w / 2.0), brush);
                }
                El::Battery { r, pct, power, saver } => {
                    let cy = (r.top + r.bottom) / 2.0;
                    bar::draw_battery(rt, brush, r.left, cy, s, *pct, *power, pal.text, true, bar::charge_colour(*pct, *power, *saver, pal.text, pal));
                }
                El::Spinner { r, t0 } => {
                    let (cx, cy) = wg::center(r);
                    wg::spinner::draw(rt, brush, g, cx, cy, (r.bottom - r.top) / 2.0, wg::spinner::step_at(t0.elapsed().as_millis()), pal, s);
                }
                El::Button { r, t, style: Btn::Field { empty }, .. } => {
                    // A PIN field: the accent ring shows it takes the keys while it is shown.
                    let rad = 7.0 * s;
                    brush.SetColor(&pal.track);
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
                    brush.SetColor(&with_a(pal.accent, 0.85));
                    rt.DrawRoundedRectangle(&rr(r.left - 1.0 * s, r.top - 1.0 * s, r.right + 1.0 * s, r.bottom + 1.0 * s, rad + 1.0 * s), brush, 2.0 * s, None);
                    let tr = rf(r.left + 10.0 * s, r.top, r.right - 10.0 * s, r.bottom);
                    if let Some(fmt) = self.font(Font::Body, Align::Left) {
                        brush.SetColor(if *empty { &pal.text3 } else { &pal.text });
                        // A PIN reads better spaced out.
                        let shown: String = if !*empty { t.chars().map(|c| c.to_string()).collect::<Vec<_>>().join("\u{2009}") } else { t.clone() };
                        draw_str(rt, &shown, fmt, &tr, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                        let x = tr.left + if *empty { 0.0 } else { g.measure(fmt, &shown) + 1.0 * s };
                        brush.SetColor(&pal.accent);
                        rt.DrawLine(pt(x, r.top + 6.0 * s), pt(x, r.bottom - 6.0 * s), brush, 1.5 * s, None);
                    }
                }
                El::Button { r, t, style, id } => {
                    pushed(r, 0.035 * press(*id));
                    let role = match style {
                        Btn::Prominent => wg::button::Role::Prominent,
                        Btn::Destructive => wg::button::Role::Destructive,
                        Btn::Disabled => wg::button::Role::Disabled,
                        _ => wg::button::Role::Plain,
                    };
                    let tc = wg::button::draw_glass(rt, brush, r, role, hov(*id), pal);
                    wg::button::contrast_edge(rt, brush, r, pal, s);
                    if let Some(fmt) = self.font(Font::Body, Align::Center) {
                        brush.SetColor(&tc);
                        draw_str(rt, t, fmt, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
                    }
                    rt.SetTransform(&tf);
                }
                El::Wifi(w) => self.draw_wifi_el(g, rt, brush, pal, w, live),
                // (Only what shows: a long list has cards above and below its view.)
                El::Nc(n) if list.is_none_or(|(a, _)| n.rect().bottom > a.view.top && n.rect().top < a.view.bottom) => self.draw_nc(g, rt, brush, pal, n, live),
                El::Nc(_) => {}
                El::Icon { r, icon } => {
                    let key = (super::icon_glyph_size(r) * 10.0) as u32;
                    let f = self.glyphs.iter().find(|(k, _)| *k == key).map(|(_, f)| f);
                    crate::ui::notify::draw_icon_cached(&self.nc_icons, g, rt, brush, pal, icon, *r, f);
                }
            }
        }
        // Keyboard focus ring (HIG: full keyboard access, a visible focus).
        if !live {
            return;
        }
        // (The Wi‑Fi sheet draws its own rings, following each control's corners.)
        if let Some((r, view)) = self.kbd_focus.filter(|f| !wifi::owns(*f)).and_then(|f| scroll::find(els, f)) {
            // (Around a row of a list: cut where the list is, but for the ring's own width.)
            if let Some(v) = view {
                rt.PushAxisAlignedClip(&rf(v.left, v.top - 3.0 * s, v.right, v.bottom + 3.0 * s), D2D1_ANTIALIAS_MODE_ALIASED);
            }
            wg::focus_ring(rt, brush, &r, ((r.bottom - r.top) / 2.0).min(12.0 * s), pal, s);
            if view.is_some() {
                rt.PopAxisAlignedClip();
            }
        }
    }
}

/// The off look of a round toggle: a glass bead. The control fill, a sheen in its upper half
/// and a rim lit from above (bright on top, faint below); `a` fades it (on/off cross-fade).
unsafe fn glass_bead(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, c: windows_numerics::Vector2, rad: f32, s: f32, pal: &Palette, a: f32) {
    let ell = D2D1_ELLIPSE { point: c, radiusX: rad, radiusY: rad };
    let fill = if pal.dark || pal.hc || pal.opaque.is_some() { pal.control } else { col(0.0, 0.0, 0.0, 0.075) };
    brush.SetColor(&with_a(fill, fill.a * a));
    rt.FillEllipse(&ell, brush);
    if pal.hc || pal.opaque.is_some() {
        return;
    }
    let (sheen, hi, lo) = if pal.dark { (0.07, 0.34, 0.10) } else { (0.30, 0.95, 0.45) };
    if let Some(b) = linear(rt, pt(c.X, c.Y - rad), pt(c.X, c.Y + rad * 0.2), &[(0.0, col(1.0, 1.0, 1.0, sheen * a)), (1.0, col(1.0, 1.0, 1.0, 0.0))]) {
        rt.FillEllipse(&ell, &b);
    }
    let w = (1.0 * s).max(1.0);
    let rim = D2D1_ELLIPSE { point: c, radiusX: rad - w / 2.0, radiusY: rad - w / 2.0 };
    if let Some(b) = linear(rt, pt(c.X, c.Y - rad), pt(c.X, c.Y + rad), &[(0.0, col(1.0, 1.0, 1.0, hi * a)), (0.5, col(1.0, 1.0, 1.0, lo * 0.4 * a)), (1.0, col(1.0, 1.0, 1.0, lo * a))]) {
        rt.DrawEllipse(&rim, &b, w, None);
    }
}

/// Contrast themes: a module's place or highlight as an outline.
unsafe fn frame(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: &D2D_RECT_F, c: D2D1_COLOR_F, s: f32) {
    let i = 1.0 * s;
    brush.SetColor(&c);
    rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, crate::ui::radii::CARD * s - i), brush, 2.0 * s, None);
}

/// Edit Controls: the button on a module's corner, a grey bead with a minus, or with the two
/// arrow heads of "make it larger or smaller". `k` = hovered.
unsafe fn draw_badge(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, r: &D2D_RECT_F, kind: modules::Badge, k: f32, s: f32) {
    let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let rad = (r.right - r.left) / 2.0;
    let ell = |rad: f32| D2D1_ELLIPSE { point: c, radiusX: rad, radiusY: rad };
    // Its edge first, so it stands off the module it sits on.
    brush.SetColor(&if pal.hc { pal.text } else { col(0.0, 0.0, 0.0, if pal.dark { 0.35 } else { 0.12 }) });
    rt.FillEllipse(&ell(rad), brush);
    let (rest, over) = if pal.dark { (0.42, 0.52) } else { (0.97, 1.0) };
    let v = rest + (over - rest) * k.clamp(0.0, 1.0);
    brush.SetColor(&if pal.hc { mix(pal.control, pal.accent, k) } else { col(v, v, v, 1.0) });
    rt.FillEllipse(&ell(rad - 1.0 * s), brush);
    brush.SetColor(&if pal.hc { mix(pal.text, pal.on_accent, k) } else if pal.dark { col(1.0, 1.0, 1.0, 0.95) } else { col(0.0, 0.0, 0.0, 0.72) });
    let w = 1.5 * s;
    match kind {
        modules::Badge::Remove => rt.DrawLine(pt(c.X - 3.6 * s, c.Y), pt(c.X + 3.6 * s, c.Y), brush, w, None),
        modules::Badge::Resize => {
            // Corners at the top left and the bottom right, joined by the diagonal.
            let (d, a) = (3.2 * s, 3.4 * s);
            for k in [-1.0f32, 1.0] {
                let (x, y) = (c.X + k * d, c.Y + k * d);
                rt.DrawLine(pt(x, y), pt(x - k * a, y), brush, w, None);
                rt.DrawLine(pt(x, y), pt(x, y - k * a), brush, w, None);
            }
            rt.DrawLine(pt(c.X - d, c.Y - d), pt(c.X + d, c.Y + d), brush, w * 0.8, None);
        }
    }
}

/// System indigo (HIG colours), Focus / Do Not Disturb.
fn indigo(pal: &Palette) -> D2D1_COLOR_F {
    if pal.dark {
        col(94.0 / 255.0, 92.0 / 255.0, 230.0 / 255.0, 1.0)
    } else {
        col(88.0 / 255.0, 86.0 / 255.0, 214.0 / 255.0, 1.0)
    }
}

/// A module platter (Control Center modules, Notification Center cards), macOS 26: glass on the
/// panel's glass, not a flat card. A translucent fill lit from above (a little more opaque at
/// the top), the specular rim of the glass (`glass_rim`, both diagonals) and a faint contour
/// just outside that sets it off the panel. Continuous corners like the panel. No blur and no
/// lens (software drawing only, ADR-012). Opaque surfaces (transparency off, contrast themes)
/// keep the plain card with a hairline. The opacity set on `brush` counts for all of it.
pub(super) unsafe fn platter(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, r: D2D_RECT_F, rad: f32, s: f32, pal: &Palette) {
    let a = brush.GetOpacity();
    if pal.opaque.is_some() {
        // (`draw_card`'s opaque look.)
        brush.SetColor(&pal.card);
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        brush.SetColor(&pal.hairline);
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
        return;
    }
    let Some(shape) = g.glass_shape(r, rad) else {
        draw_card(rt, r, rad, s, pal);
        return;
    };
    // Contour: 1 px outside the edge (the platter sits on the glass, a hair above it).
    if let Some(ring) = g.glass_ring(r, rad, 1.0 * s, 0.0) {
        brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.28 } else { 0.035 }));
        rt.FillGeometry(&ring, brush, None);
    }
    let (top, bottom) = if pal.dark { (0.115, 0.07) } else { (0.44, 0.24) };
    match linear(rt, pt(0.0, r.top), pt(0.0, r.bottom), &[(0.0, col(1.0, 1.0, 1.0, top)), (1.0, col(1.0, 1.0, 1.0, bottom))]) {
        Some(b) => {
            b.SetOpacity(a);
            rt.FillGeometry(&shape, &b, None);
        }
        None => {
            brush.SetColor(&col(1.0, 1.0, 1.0, (top + bottom) / 2.0));
            rt.FillGeometry(&shape, brush, None);
        }
    }
    let (tl, br) = if pal.dark { (0.30, 0.14) } else { (0.95, 0.60) };
    glass_rim(g, rt, r, rad, s, tl * a, br * a);
}

/// Run `f` inside a layer: an optional clip geometry and a group opacity (1.0 and no clip =
/// no layer at all). The world transform is reset first, so the clip and `bounds` (where the
/// content can be: the layer is only that big) are in surface pixels.
pub(super) unsafe fn with_layer(rt: &ID2D1RenderTarget, clip: Option<&ID2D1Geometry>, bounds: D2D_RECT_F, opacity: f32, f: impl FnOnce()) {
    rt.SetTransform(&Matrix3x2::identity());
    if clip.is_none() && opacity >= 0.999 {
        f();
        return;
    }
    if opacity <= 0.001 {
        return;
    }
    let params = D2D1_LAYER_PARAMETERS {
        contentBounds: bounds,
        geometricMask: std::mem::ManuallyDrop::new(clip.cloned()),
        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        maskTransform: Matrix3x2::identity(),
        opacity,
        opacityBrush: std::mem::ManuallyDrop::new(None),
        layerOptions: D2D1_LAYER_OPTIONS_NONE,
    };
    rt.PushLayer(&params, None);
    f();
    rt.PopLayer();
    rt.SetTransform(&Matrix3x2::identity());
    // The layer parameters hold a reference to the clip: release it.
    let _ = std::mem::ManuallyDrop::into_inner(params.geometricMask);
}

pub(super) fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    col(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t)
}

/// Draw a short string without a heap buffer (labels fit in 64 UTF-16 units).
pub(super) unsafe fn draw_str(rt: &ID2D1RenderTarget, t: &str, fmt: &IDWriteTextFormat, r: &D2D_RECT_F, brush: &ID2D1SolidColorBrush, opt: D2D1_DRAW_TEXT_OPTIONS) {
    let mut buf = [0u16; 64];
    let mut n = 0;
    for u in t.encode_utf16() {
        if n == buf.len() {
            let v: Vec<u16> = t.encode_utf16().collect();
            rt.DrawText(&v, fmt, r, brush, opt, DWRITE_MEASURING_MODE_NATURAL);
            return;
        }
        buf[n] = u;
        n += 1;
    }
    rt.DrawText(&buf[..n], fmt, r, brush, opt, DWRITE_MEASURING_MODE_NATURAL);
}

/// The Now Playing transport symbols filled, like SF Symbols' `backward.fill`, `play.fill`,
/// `pause.fill` and `forward.fill` (the icon font only has outlined ones). `h` = symbol height.
unsafe fn transport(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, g: &Gfx, ch: char, c: windows_numerics::Vector2, h: f32) {
    let Ok(path) = g.d2d.CreatePathGeometry() else { return };
    let Ok(sink) = path.Open() else { return };
    // A triangle pointing right (`dir` 1) or left (-1), its tip at `tip`; corners softened by
    // a round line join drawn over it.
    let tri = |tip_x: f32, w: f32, dir: f32| {
        sink.BeginFigure(pt(tip_x - dir * w, c.Y - h / 2.0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddLine(pt(tip_x, c.Y));
        sink.AddLine(pt(tip_x - dir * w, c.Y + h / 2.0));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
    };
    match ch {
        G_PLAY => tri(c.X + h * 0.48, h * 0.86, 1.0),
        G_NEXT | G_PREV => {
            let dir = if ch == G_NEXT { 1.0 } else { -1.0 };
            let w = h * 0.66;
            tri(c.X + dir * w, w, dir);
            tri(c.X, w, dir);
        }
        _ => {
            let (bw, gap) = (h * 0.30, h * 0.26);
            for x0 in [c.X - gap / 2.0 - bw, c.X + gap / 2.0] {
                sink.BeginFigure(pt(x0, c.Y - h / 2.0), D2D1_FIGURE_BEGIN_FILLED);
                sink.AddLine(pt(x0 + bw, c.Y - h / 2.0));
                sink.AddLine(pt(x0 + bw, c.Y + h / 2.0));
                sink.AddLine(pt(x0, c.Y + h / 2.0));
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            }
        }
    }
    if sink.Close().is_err() {
        return;
    }
    rt.FillGeometry(&path, brush, None);
    // Soft corners (SF's filled symbols are slightly rounded).
    rt.DrawGeometry(&path, brush, h * 0.10, &g.round);
}
