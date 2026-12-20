//! Unibody menu bar: the colours of what meets the bar, the desktop switcher and windows
//! dropped under the bar.

use super::*;

impl App {
    /// Unibody menu bar (vault: Architecture/Menu Bar over Windows): find what meets the bar and
    /// give the bar its colours. `sample` = read the screen row again even for windows whose
    /// colours are known (an app repaints after activation, theme changes). Event-driven only;
    /// nothing in game mode, no process handles (z-order walk + one BitBlt of one row).
    pub(super) fn bar_fill(&mut self, sample: bool) {
        // Every display's bar in turn (ADR-028).
        if self.bar_at.is_none() && !self.bars.is_empty() {
            return self.fill_bars(sample);
        }
        // (Over an app in full screen it has a face of its own, ADR-032.)
        let Some((bx, bw, bottom)) = self.bar.as_ref().filter(|b| !b.over).map(|b| (b.x, b.w, b.y + b.h)) else { return };
        // While desktops slide the bar stays clear (see `start_vd_switch`).
        // (No screen reads while a game runs on another display either, ADR-026.)
        if self.game_mode || self.vd.on || self.staged() {
            return;
        }
        if !self.cfg.menubar_match || self.pal.hc {
            self.fill.sig.clear();
            if self.bar.as_mut().is_some_and(|b| b.set_fill(None, false)) {
                self.render_bar();
                self.start_anim();
            }
            return;
        }
        let row = bottom + (2.0 * self.scale).round().max(2.0) as i32;
        let mon = RECT { left: bx, right: bx + bw, ..self.mon };
        let occluders = [self.menu.root.fg, self.menu.root.bg, self.menu.sub.fg, self.menu.sub.bg, self.panel.fg, self.panel.bg, self.preview.fg, self.preview.bg].map(|h| h.0 as isize);
        let (skip, me) = (self.fill.skip, unsafe { GetCurrentProcessId() });
        let occ = |h: HWND| occluders.contains(&(h.0 as isize)) && unsafe { IsWindowVisible(h).as_bool() };
        let ign = |h: HWND| h.0 as isize == skip || sysinfo::window_pid(h) == me;
        let (spans, covered) = crate::ui::barfill::layout(mon, bottom, row, &occ, &ign);
        let changed = spans != self.fill.sig;
        if crate::util::debug() {
            log(&format!("fill: sample={sample} spans={:?} covered={covered:?}", spans.iter().map(|s| (s.hwnd, s.x0, s.x1, s.frame.top)).collect::<Vec<_>>()));
        }
        let missing = spans.iter().any(|sp| self.fill.cache.get(&sp.hwnd).is_none_or(|c| c.0 != sp.frame));
        // Nothing meets the bar: no sampling at all (the clear bar keeps the wallpaper's tone).
        // Never sample while a genie plays over the screen (it would be in the row).
        if (sample || missing) && !spans.is_empty() && !self.genie.active() {
            if let Some(px) = crate::ui::barfill::sample_row(bx, row, bw) {
                let radius = (24.0 * self.scale).round() as i32;
                for sp in &spans {
                    let c = crate::ui::barfill::span_colors(&px, sp, radius);
                    if !c.is_empty() {
                        self.fill.cache.insert(sp.hwnd, (sp.frame, c));
                    }
                }
            }
            if self.fill.cache.len() > 64 {
                self.fill.cache.retain(|&k, _| unsafe { IsWindow(Some(HWND(k as *mut _))).as_bool() });
            }
        }
        // No window meets the bar: no column buffer (this runs on every drag step).
        let mut cols = if spans.is_empty() { Vec::new() } else { vec![[0f32; 4]; bw.max(1) as usize] };
        // Spans come front to back: a column belongs to the frontmost window over it (its
        // visible part, or the part only our own menus or a floating window hide), whether or
        // not that window colours the bar; a window behind never paints over it.
        let mut claimed = vec![false; cols.len()];
        let mut any = false;
        for sp in &spans {
            let mine: Vec<usize> = (sp.x0.max(0)..sp.x1.min(cols.len() as i32)).map(|x| x as usize).filter(|&x| !claimed[x]).collect();
            for &x in &mine {
                claimed[x] = true;
            }
            let Some((_, c)) = self.fill.cache.get(&sp.hwnd) else { continue };
            let n = (sp.x1 - sp.x0) as usize;
            // Moved or resized since its sample: same width keeps its columns, a solid colour
            // stretches; anything else waits for the next sample.
            let solid = c.windows(2).all(|p| p[0] == p[1]);
            if c.len() != n && !solid {
                continue;
            }
            // The bar is system chrome: it joins only a window of the same appearance (dark
            // window in Dark Mode, light window in Light Mode). A white app under a dark system
            // keeps the clear bar, as macOS does, instead of a glaring white strip.
            if !crate::ui::barfill::fits_appearance(c, self.pal.dark) {
                continue;
            }
            any |= !mine.is_empty();
            for x in mine {
                let i = x - sp.x0 as usize;
                cols[x] = if c.len() == n { c[i] } else { c[0] };
            }
        }
        self.fill.sig = spans;
        if self.bar.as_mut().is_some_and(|b| b.set_fill(any.then_some(cols), false)) {
            self.render_bar();
            self.start_anim();
        }
        // Something new met the bar (or left it): it may still be painting, look again shortly.
        if changed && !self.fill.sig.is_empty() {
            self.one_shot(TIMER_FILL, 90);
            self.one_shot(TIMER_FILL2, 350);
            self.one_shot(TIMER_FILL3, 900);
        }
    }

    /// Windows' desktop switcher came up (seen as SHOW or as the foreground window): the bar
    /// waits behind it, invisible; a 100 ms check (only while it is up) sees it go.
    pub(super) fn start_vd_switch(&mut self, h: HWND) {
        if self.game_mode || h.is_invalid() || (self.vd.on && self.vd.switcher == h.0 as isize) {
            return;
        }
        if crate::util::debug() {
            log(&format!("desktop switcher up {:?}", h.0));
        }
        self.vd.on = true;
        self.vd.switcher = h.0 as isize;
        self.vd.ticks = 0;
        // Both desktops slide with the travel copy (one window, the same pixels on both): no app
        // menus on it; it keeps the colour of the desktop being left (Arfa's choice 2026-12-03),
        // and the new desktop's colour fades in on arrival.
        self.each_bar(|b| b.set_travel(true));
        self.render_bar();
        self.start_anim();
        self.one_shot(TIMER_VDSWITCH, 100);
    }

    /// The desktop switcher is gone: take the new desktop's colours (the row under the bar showed
    /// sliding desktops until now), then slide the bar back in.
    pub(super) fn end_vd_switch(&mut self) {
        if !std::mem::take(&mut self.vd.on) {
            return;
        }
        if crate::util::debug() {
            log("desktop switcher gone: the bar takes over from its travel copy");
        }
        self.each_bar(|b| b.set_travel(false));
        self.forget_fills();
        self.bar_fill(true);
        self.render_bar();
        self.start_anim();
    }

    /// A window was dropped after a drag. If its title bar ended up under the menu bar, move it
    /// down to the bar's edge (on macOS a title bar never sits under the menu bar). Then check
    /// the unibody fill (it may have been snapped).
    pub(super) fn on_move_end(&mut self, h: HWND) {
        if self.game_mode {
            return;
        }
        let Some((bx, bw, bottom)) = self.bar.as_ref().map(|b| (b.x, b.w, b.y + b.h)) else { return };
        if h.is_invalid() {
            return;
        }
        // The bar of the display it was dropped on.
        if self.bar_at.is_none() && !self.bars.is_empty() {
            let k = self.bar_under(h);
            self.with_bar(k, |a| a.on_move_end(h));
            // (The display it came from too.)
            return self.bar_fill(false);
        }
        unsafe {
            let root = GetAncestor(h, GA_ROOT);
            let root = if root.is_invalid() { h } else { root };
            let ex = WINDOW_EX_STYLE(GetWindowLongW(root, GWL_EXSTYLE) as u32);
            let movable = !root.is_invalid()
                && sysinfo::window_pid(root) != GetCurrentProcessId()
                && IsWindowVisible(root).as_bool()
                && !IsZoomed(root).as_bool()
                && !IsIconic(root).as_bool()
                && !IsWindowArranged(root).as_bool()
                && !ex.contains(WS_EX_TOOLWINDOW);
            let mut wr = RECT::default();
            if movable && GetWindowRect(root, &mut wr).is_ok() {
                let mut fr = wr;
                let _ = DwmGetWindowAttribute(root, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fr as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32);
                let under = fr.left < bx + bw && fr.right > bx && fr.top < bottom && fr.top >= self.mon.top - 8 && fr.bottom > bottom;
                if under {
                    let dy = bottom - fr.top;
                    let _ = SetWindowPos(root, None, wr.left, wr.top + dy, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
                }
            }
        }
        self.bar_fill(false);
    }
}
