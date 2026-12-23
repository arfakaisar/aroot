//! Panel motion: the fade, the bloom, the view change (height + cross-fade), control micro-animations, spinner steps and window placement.

use super::*;

impl Panel {
    /// One animation step: the fade-in and the Control Center's view change (height +
    /// cross-fade). true = still running.
    pub fn fade_step(&mut self, g: &Gfx, pal: &Palette) -> bool {
        if let Some(t0) = self.closing {
            let t = t0.elapsed().as_secs_f32() / CLOSE_SECS;
            if t >= 1.0 {
                self.finish_close();
                return false;
            }
            let a = 1.0 - ease_out(t);
            self.host.set_opacity(a);
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
            return true;
        }
        if !self.open {
            return false;
        }
        let dt = self.clock.dt();
        let mut running = false;
        let mut fade_a = None;
        // Bloom: the glass and its content grow out of the status item.
        let mut bloom_frame = false;
        if let Some(b) = &mut self.bloom {
            bloom_frame = true;
            if !b.step(crate::ui::motion::snappy(0.42), dt, 0.0005) {
                self.bloom = None;
                self.bloom_bmp = None;
            }
        }
        let fx_moving = self.fx_step(dt);
        let bar_fades = self.list_bar_step();
        let gliding = self.edit_step(dt);
        // Notification Center: cards fanning out, closing up, coming and going.
        let cards = self.nc_step(dt);
        running |= self.bloom.is_some() || fx_moving || bar_fades || gliding || self.nc_moving();
        // (Spinners step on their own one-shot timer: `spin_tick`.)
        if self.fade.is_some() {
            let (a, r) = self.fade_now();
            self.host.set_opacity(a);
            fade_a = Some(a);
            running |= r;
            if !r {
                self.fade = None;
            }
        }
        if cards {
            // (Lays out, places and draws; the slide in included.)
            self.relayout(g, pal);
        } else if self.hanim.is_some() || self.xfade.is_some() || bloom_frame {
            let done_h = self.hanim.map(|(t, _)| t.elapsed().as_secs_f32() >= VIEW_ANIM_SECS).unwrap_or(true);
            let done_x = self.xfade.as_ref().map(|(t, _, _)| t.elapsed().as_secs_f32() >= VIEW_ANIM_SECS).unwrap_or(true);
            if done_h {
                self.hanim = None;
            }
            if done_x {
                self.xfade = None;
            }
            running |= !(done_h && done_x);
            // Every frame moves the glass; the last one also shrinks the window to its final size.
            self.place();
            self.render(g, pal);
        } else if self.wifi_animating() || fx_moving || bar_fades || gliding {
            // The wrong-password shake, control micro-animations, a list's scroll bar, modules
            // gliding to their new place (bounded).
            running |= self.wifi_animating();
            self.render(g, pal);
        } else if let Some(a) = fade_a {
            self.surf.present(self.fg, self.sx, self.sy, (a * 255.0) as u8);
        }
        if !running {
            self.clock.reset();
        }
        running
    }

    /// What one control's micro-animation heads for now (None = not animated).
    pub(super) fn fx_target(&self, e: &El) -> Option<(u32, fx::Target)> {
        let (id, on, val) = match e {
            El::Circle { id, on, .. } => (*id, *on as u8 as f32, 0.0),
            El::Switch { id, on, .. } => (*id, *on as u8 as f32, 0.0),
            El::Slider { id, v, .. } => (*id, 0.0, v.unwrap_or(0.0)),
            El::Seg { id, sel, .. } => (*id, 0.0, sel.map(|i| i as f32).unwrap_or(-1.0)),
            El::Row { id, .. } | El::Button { id, .. } | El::Scrub { id, .. } | El::Badge { id, .. } => (*id, 0.0, 0.0),
            El::Nc(n) => (n.rect_id().map_or(0, |r| r.1), 0.0, 0.0),
            _ => return None,
        };
        if id == 0 {
            return None;
        }
        let held = self.pressed == Some(id) && self.drag.is_none();
        let dragging = self.drag == Some(id) || (matches!(e, El::Slider { .. }) && self.mute_press.is_some() && self.pressed == Some(id));
        let press = if dragging || held { 1.0 } else { 0.0 };
        Some((id, fx::Target { hover: (self.hover == Some(id)) as u8 as f32, press, on, val, dragging }))
    }

    /// The animation state of control `id`, looked up at `at` first (the list keeps the
    /// elements' order, so this is nearly always a hit).
    pub(super) fn fx_find(fx: &[(u32, Fx)], at: usize, id: u32) -> Option<Fx> {
        match fx.get(at) {
            Some((i, f)) if *i == id => Some(*f),
            _ => fx.iter().find(|(i, _)| *i == id).map(|(_, f)| *f),
        }
    }

    /// Advance the micro-animations. true = some still move. New controls start at rest.
    pub(super) fn fx_step(&mut self, dt: f32) -> bool {
        let curves = fx::Curves::now();
        let mut moving = false;
        let mut next = std::mem::take(&mut self.fx_spare);
        next.clear();
        for e in &self.els {
            let Some((id, t)) = self.fx_target(e) else { continue };
            let mut f = Self::fx_find(&self.fx, next.len(), id).unwrap_or_else(|| Fx::rest(&t));
            moving |= f.step(&t, &curves, dt);
            next.push((id, f));
        }
        self.fx_spare = std::mem::replace(&mut self.fx, next);
        moving
    }

    /// Some control isn't where its state says (a hover, press or state change just came in).
    pub(super) fn fx_pending(&self) -> bool {
        let mut k = 0;
        for e in &self.els {
            let Some((id, t)) = self.fx_target(e) else { continue };
            if Self::fx_find(&self.fx, k, id).is_some_and(|f| !f.at_rest_on(&t)) {
                return true;
            }
            k += 1;
        }
        false
    }

    pub(super) fn fx(&self, id: u32) -> Option<&Fx> {
        if id == 0 {
            return None;
        }
        self.fx.iter().find(|(i, _)| *i == id).map(|(_, f)| f)
    }

    /// A view animation was started by the last call: the app runs frames (`fade_step`).
    pub fn take_anim(&mut self) -> bool {
        std::mem::take(&mut self.anim_kick)
    }

    /// The fade-in right now: (alpha, still running).
    pub(super) fn fade_now(&self) -> (f32, bool) {
        match (self.fade, self.fade_quick) {
            (Some(t0), true) => {
                let t = t0.elapsed().as_secs_f32() / crate::ui::menu::SWITCH_FADE;
                (ease_out(t), t < 1.0)
            }
            (f, _) => fade_alpha(f),
        }
    }

    /// Bloom: (scale, origin x, origin y in surface pixels) while the panel grows open.
    pub(super) fn bloom_k(&self) -> Option<(f32, f32, f32)> {
        // The Notification Center slides in instead (`slide_dx`).
        if self.kind == Some(PanelKind::Notifications) {
            return None;
        }
        let b = self.bloom?;
        let k = 0.86 + 0.14 * b.x;
        let m = self.margin;
        // From the middle of its menu bar item.
        let ox = ((self.anchor.0 + self.anchor.1) as f32 / 2.0 - self.sx as f32).clamp(m, m + self.w);
        Some((k, ox, m))
    }

    /// The glass rect in surface pixels right now (height animation and bloom applied).
    pub(super) fn glass_now(&self) -> D2D_RECT_F {
        let m = self.margin;
        let g = rf(m, m, m + self.w, m + self.cur_h());
        match self.bloom_k() {
            Some((k, ox, oy)) => rf(ox + (g.left - ox) * k, oy + (g.top - oy) * k, ox + (g.right - ox) * k, oy + (g.bottom - oy) * k),
            None => g,
        }
    }

    // ------------------------------------------------------------ spinners

    /// The spinners on screen (Wi‑Fi join, Bluetooth search): the step each shows now (-1 =
    /// none or still) and the ms until the next step (None = nothing turns).
    pub(super) fn spin_now(&self) -> ((i64, i64), Option<u32>) {
        let mut next: Option<u32> = None;
        let mut at = |step: i64, per_s: f32, e: f32| {
            let ms = (((step + 1) as f32 / per_s - e) * 1000.0).ceil().max(1.0) as u32;
            next = Some(next.map_or(ms, |n| n.min(ms)));
        };
        let mut wifi = -1;
        if !self.offscreen && (self.connecting.is_some() || self.wifi_waiting() || self.wifi.scanning) && self.wifi_shown() && self.els.iter().any(|e| matches!(e, El::Wifi(wifi::WEl::Spinner { .. }))) {
            if let Some(t) = self.wfx.spin {
                let e = t.elapsed().as_secs_f32();
                if e < 10.0 {
                    // The same step the drawing uses (`draw_wel`).
                    wifi = (e * 12.0) as i64;
                    at(wifi, 12.0, e);
                }
            }
        }
        let mut bt = -1;
        if !self.offscreen && self.view == CcView::Bluetooth && self.bt_spinning() && self.els.iter().any(|e| matches!(e, El::Spinner { .. })) {
            if let Some(t) = self.bt_scan {
                let ms = t.elapsed().as_millis();
                bt = (ms / BT_SPIN_STEP_MS) as i64;
                at(bt, 1000.0 / BT_SPIN_STEP_MS as f32, ms as f32 / 1000.0);
            }
        }
        ((wifi, bt), next)
    }

    /// Arm the one-shot timer for the next spinner step (nothing turns: no timer).
    pub(super) fn arm_spin(&self) {
        if self.offscreen || !self.open {
            return;
        }
        if let (_, Some(ms)) = self.spin_now() {
            unsafe {
                SetTimer(Some(self.fg), SPIN_TIMER, ms.max(10), Some(post_async));
            }
        }
    }

    /// The spinner timer came back (through `on_async`): true = a step changed (draw again).
    /// The Bluetooth spinner's time is up: the view is laid out without it.
    pub(super) fn spin_tick(&mut self, g: &Gfx, pal: &Palette) -> bool {
        if self.view == CcView::Bluetooth && !self.bt_spinning() && self.els.iter().any(|e| matches!(e, El::Spinner { .. })) {
            // The spinner goes; an empty list gets its note (the search goes on silently).
            self.relayout(g, pal);
            return false;
        }
        if self.wifi_shown() && self.wifi_waiting() && self.wfx.spin.is_some_and(|t| t.elapsed().as_secs_f32() >= 10.0) {
            // No answer about the Wi‑Fi status: say so, with "Try Again" (a late one still counts).
            self.wifi.failed = true;
            self.relayout(g, pal);
            return false;
        }
        let changed = self.spin_now().0 != self.spin_drawn;
        self.arm_spin();
        changed
    }

    pub(super) fn kill_timers(&mut self) {
        self.drag_pending = None;
        if self.offscreen {
            return;
        }
        unsafe {
            let _ = KillTimer(Some(self.fg), SPIN_TIMER);
            let _ = KillTimer(Some(self.fg), DRAG_TIMER);
            let _ = KillTimer(Some(self.fg), FORGET_TIMER);
            let _ = KillTimer(Some(self.fg), SCROLL_TIMER);
            let _ = KillTimer(Some(self.fg), playing::PLAY_TIMER);
        }
    }

    /// 0..1 progress (eased) of an animation that started at `t`.
    pub(super) fn anim_t(t: Instant) -> f32 {
        ease_out(t.elapsed().as_secs_f32() / VIEW_ANIM_SECS)
    }

    /// Height of the glass right now (animated between views).
    pub(super) fn cur_h(&self) -> f32 {
        match self.hanim {
            Some((t, from)) => from + (self.h - from) * Self::anim_t(t),
            None => self.h,
        }
    }

    /// The Notification Center opening: how far right of its place it still is (px), from off
    /// the screen's edge to 0 on the opening spring (Reduce Motion: no slide, only the fade).
    pub(super) fn slide_dx(&self) -> i32 {
        match (self.kind, self.bloom) {
            (Some(PanelKind::Notifications), Some(b)) => ((1.0 - b.x) * (self.w + 16.0 * self.s + self.margin)).round() as i32,
            _ => 0,
        }
    }

    /// Control Center's modules are pieces of glass of their own, without a panel behind them (macOS
    /// 26 on). Only Liquid Glass can: DWM's fallback and the opaque looks keep the panel, and so
    /// do the views inside it.
    pub(super) fn tiled(&self) -> bool {
        self.kind == Some(PanelKind::Control) && self.view == CcView::Main && crate::ui::backdrop::shader_rim() && !crate::ui::backdrop::solid() && !crate::ui::appearance::high_contrast()
    }

    /// The pieces of glass in the content window's pixels, bloom included.
    pub(super) fn tiles(&self) -> Vec<(i32, i32, i32, i32, f32)> {
        let m = self.margin;
        let (k, ox, oy) = self.bloom_k().unwrap_or((1.0, 0.0, 0.0));
        let at = |r: &D2D_RECT_F, rad: f32| {
            let x = |v: f32| (ox + (v + m - ox) * k).round() as i32;
            let y = |v: f32| (oy + (v + m - oy) * k).round() as i32;
            (x(r.left), y(r.top), x(r.right) - x(r.left), y(r.bottom) - y(r.top), rad * k)
        };
        let els = self.els.iter().filter_map(|e| match e {
            El::Card(r) => Some(at(r, TILE_RADIUS * self.s)),
            El::Pill(r) => Some(at(r, (r.bottom - r.top) / 2.0)),
            _ => None,
        });
        els.collect()
    }

    /// Position the windows: the glass at its current height, the content window big enough for
    /// the whole animation (its extra rows are transparent, so clicks go through them).
    pub(super) fn place(&mut self) {
        let s = self.s;
        let x = panel_x(self.kind, self.anchor, self.w, (self.mon.left, self.mon.right), s).round() as i32;
        let x = x + self.slide_dx();
        let y = self.top;
        self.sx = x - self.margin as i32;
        self.sy = y - self.margin as i32;
        let tall = self.hanim.map(|(_, from)| from.max(self.h)).unwrap_or(self.h).max(self.nc_tall());
        let sw = (self.w + self.margin * 2.0) as i32;
        let sh = (tall + self.margin * 2.0).ceil() as i32;
        let _ = self.surf.resize(sw, sh);
        if self.offscreen {
            return;
        }
        // The glass face: the same (snapped) rect the chrome is drawn at, bloom included.
        let gl = self.glass_now();
        let (gx, gy) = ((self.sx as f32 + gl.left).round() as i32, (self.sy as f32 + gl.top).round() as i32);
        let (gr, gb) = ((self.sx as f32 + gl.right).round() as i32, (self.sy as f32 + gl.bottom).round() as i32);
        let _ = (x, y);
        if self.tiled() {
            // Room for the dimmed screen around them (none over the menu bar).
            let (f, up) = ((60.0 * s).round() as i32, (6.0 * s).round() as i32);
            let (dx, dy) = (self.sx - (gx - f), self.sy - (gy - up));
            let list = self.tiles().into_iter().map(|(x, y, w, h, r)| (x + dx, y + dy, w, h, r)).collect();
            let t = crate::ui::liquid::Tiles { list, area: (f, up, gr - gx, gb - gy), fade: f as f32 };
            self.host.place_tiles((gx - f, gy - up, gr - gx + 2 * f, gb - gy + up + f), t, true);
        } else {
            self.host.one_shape();
            self.host.place(gx, gy, gr - gx, gb - gy, panel_radius(self.kind) * s, true);
        }
        unsafe {
            crate::ui::motion::prof_phase(crate::ui::motion::PH_PLACE, || {
                let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), self.sx, self.sy, sw, sh, SWP_NOACTIVATE);
            });
        }
    }
}

/// Corner radius of a module that is a piece of glass of its own (DIP).
pub(super) const TILE_RADIUS: f32 = 22.0;

/// Left edge of a panel `w` wide under the menu bar item at `item` (left, right), on a display
/// from `mon`.0 to `mon`.1. Battery, Wi‑Fi and the calendar start where their item starts; the
/// Control Center and the Notification Center end at theirs, in the bar's corner (macOS). All of
/// them shift to stay on the display.
fn panel_x(kind: Option<PanelKind>, item: (i32, i32), w: f32, mon: (i32, i32), s: f32) -> f32 {
    let x = match kind {
        Some(PanelKind::Battery | PanelKind::Wifi | PanelKind::Calendar) => item.0 as f32,
        _ => item.1 as f32 - w + 6.0 * s,
    };
    x.min(mon.1 as f32 - w - 8.0 * s).max(mon.0 as f32 + 8.0 * s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_hang_from_their_item() {
        let x = |k, item, mon| panel_x(Some(k), item, 300.0, mon, 1.0);
        let (home, left) = ((0, 1920), (-1920, 0));
        for k in [PanelKind::Battery, PanelKind::Wifi, PanelKind::Calendar] {
            assert_eq!(x(k, (1000, 1030), home), 1000.0, "left edges line up");
            assert_eq!(x(k, (1700, 1730), home), 1612.0, "shifted to stay on the display");
            assert_eq!(x(k, (-900, -870), left), -900.0);
            assert_eq!(x(k, (-100, -70), left), -308.0);
        }
        for k in [PanelKind::Control, PanelKind::Notifications] {
            assert_eq!(x(k, (1770, 1800), home), 1506.0);
            assert_eq!(x(k, (1890, 1920), home), 1612.0);
        }
        // Wider than what is left of it: the left margin holds.
        assert_eq!(x(PanelKind::Wifi, (5, 30), home), 8.0);
        // No item to hang from (no menu bar): the display's corner.
        assert_eq!(x(PanelKind::Wifi, (1912, 1912), home), 1612.0);
    }
}
