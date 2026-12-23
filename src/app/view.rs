//! Layout, rendering, the animation frame, palette and glass of the dock and menu bar.

use super::*;
use crate::system::appbar;

/// What Liquid Glass's renderer should do.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Renderer {
    Run,
    /// A game runs: later.
    Wait,
    /// Every surface is solid (transparency effects off, a contrast theme, the energy saver): no
    /// device and no exclusion from screen captures until one is glass again.
    Solid,
    /// Switched off, or DWM's glass here (Remote Desktop).
    Off,
}

fn renderer(on: bool, solid: bool, game: bool) -> Renderer {
    match (on, solid, game) {
        (false, ..) => Renderer::Off,
        (_, true, _) => Renderer::Solid,
        (_, _, true) => Renderer::Wait,
        _ => Renderer::Run,
    }
}

/// The Dock's liquid edge, baked from the wallpaper: only on DWM's glass, and not in the moment
/// before Liquid Glass starts (after a game, a display change): decoding and baking takes most of a
/// fifth of a second. `active` = the renderer runs, `expected` = it can. `guest` = the Dock shows
/// beside a game: that glass stays DWM's for as long as the game runs.
fn edge_wanted(setting: bool, opaque: bool, active: bool, next: Renderer, expected: bool, guest: bool) -> bool {
    let soon = expected && (next == Renderer::Run || next == Renderer::Wait && !guest);
    setting && !opaque && !active && !soon
}

thread_local! {
    /// The renderer is off only because every surface is solid.
    static FOR_SOLID: Cell<bool> = const { Cell::new(false) };
}

/// Where window `h` is (None: nowhere).
fn window_rect(h: HWND) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r) }.ok().map(|_| r)
}

impl App {
    pub(super) fn shell_windows(&self) -> Vec<HWND> {
        let mut v = vec![self.dock.bg, self.dock.fg];
        if let Some(b) = &self.bar {
            if b.glass {
                v.push(b.bg);
            }
            v.push(b.fg);
            v.push(b.travel_hwnd);
        }
        v
    }

    pub(super) fn is_own(&self, h: HWND) -> bool {
        let v = [
            self.dock.bg,
            self.dock.fg,
            self.menu.root.bg,
            self.menu.root.fg,
            self.menu.sub.bg,
            self.menu.sub.fg,
            self.panel.bg,
            self.panel.fg,
            self.genie.hwnd,
            self.genie.snap_hwnd,
            self.genie.matte_hwnd,
            self.genie.gpu_hwnd,
            self.preview.bg,
            self.preview.fg,
        ];
        // No allocation: this runs several times per window event.
        v.contains(&h)
            || self.bar.as_ref().is_some_and(|b| b.owns(h))
            || self.bars.iter().any(|e| e.bar.owns(h))
            || self.edges.iter().any(|e| e.hwnd == h)
            || self.ghost.as_ref().is_some_and(|g| g.owns(h))
            || self.pour.owns(h)
            || crate::ui::dock::comp::owns(h)
            || self.reveal.owns(h)
            || self.tips.owns(h)
            || self.is_cover(h)
            || crate::ui::desk::owns(h)
            || crate::ui::spotlight::owns(h)
            || crate::ui::capture::owns(h)
            || crate::ui::mission::owns(h)
            || crate::ui::switcher::owns(h)
            || crate::ui::dialog::owns(h)
            || crate::ui::welcome::owns(h)
            || crate::ui::notify::owns(h)
            || crate::ui::desktop::owns(h)
            || crate::ui::traffic_plate::owns(h)
            || crate::ui::perf::owns(h)
    }

    pub(super) fn register_appbars(&self) {
        if self.ui_hidden {
            return;
        }
        if let Some(b) = &self.bar {
            appbar::register(b.fg, WM_APP_APPBAR);
        }
        appbar::register(self.dock.bg, WM_APP_APPBAR);
        for e in &self.bars {
            appbar::register(e.bar.fg, WM_APP_APPBAR);
        }
    }

    /// Every bar's and the Dock's reserved space goes (quit, `--ui-hide`).
    pub(super) fn remove_appbars(&self) {
        for h in self.bar.iter().chain(self.bars.iter().map(|e| &e.bar)).map(|b| b.fg).chain([self.dock.bg]) {
            appbar::remove(h);
        }
    }

    pub(super) fn set_appbar_positions(&self) {
        if let Some(b) = &self.bar {
            appbar::set(b.fg, true, self.mon, b.h);
        }
        // Only "always" reserves space; smart/auto-hide let windows use the full height
        // and the dock slides over or away instead.
        let reserve = if self.cfg.dock_mode == DockMode::Always { self.dock.geo.reserve() } else { 0 };
        appbar::set(self.dock.bg, false, self.dock_own.map_or(self.mon, |o| o.0), reserve);
        for e in &self.bars {
            appbar::set(e.bar.fg, true, e.mon, e.bar.h);
        }
        // Shell mode: no AppBar host sets the work area (ADR-022).
        self.shell_work_area();
    }

    pub(super) fn layout_all(&mut self) {
        self.layout();
        self.forget_fills();
        self.bar_fill(true);
    }

    /// Monitor, scale, dock and bar geometry, AppBar positions (no unibody pass).
    pub(super) fn layout(&mut self) {
        // Another display's bar is in the main one's place (`with_bar`): right after that call.
        if self.bar_at.is_some() {
            self.relayout_full();
            self.one_shot(TIMER_RELAYOUT, 50);
            return;
        }
        self.layout_begins();
        self.cancel_bar_drag();
        self.hide_tip();
        self.over_end();
        // A game filling the primary: the free display (ADR-026).
        let (mon, scale) = home_monitor();
        let moved = mon != self.mon || scale != self.scale;
        self.mon = mon;
        self.scale = scale;
        // A visit ends when the monitors change; otherwise the Dock stays where it is.
        if (moved || self.dock_away.is_some_and(|(m, _)| !super::dock_visit::monitor_exists(m))) && self.dock_away.take().is_some() {
            self.dock.hide_now();
        }
        // (On its way to another display: the displays changed under it, it stays.)
        self.dock_goes = None;
        self.end_ghost();
        self.sync_dock_own();
        let (dmon, dscale) = self.dock_space();
        self.dock.configure(&self.gfx, dmon, dscale, self.cfg.icon_size, self.cfg.magnification);
        self.rebuild_edges();
        self.rebuild_screens();
        if let Some(b) = &mut self.bar {
            b.glass = self.cfg.menubar_glass;
            b.configure(&self.gfx, mon, scale, self.cfg.menubar_height, &self.cfg.logo_image);
            let (x, y, w, h) = (b.x, b.y, b.w, b.h);
            b.host.invalidate();
            b.host.place(x, y, w, h, 0.0, true);
        }
        // The other displays' bars (`menubar_displays`).
        self.sync_bars();
        self.set_appbar_positions();
        // Desktop widgets: on the monitors as they are now, under the bar.
        self.desk_sync();
        // Shell mode: the desktop under them.
        self.desktop_sync();
        // Notification banners: top right, under the bar.
        self.notify_layout();
        // Top-edge strips of displays with an app in full screen (ADR-032).
        self.sync_strips();
    }

    pub(super) fn update_wallpaper_tone(&mut self) {
        // The desktop widgets take the wallpaper's colour too (decoded only if it changed).
        crate::ui::desk::wallpaper();
        self.extra_tones();
        let Some(b) = &mut self.bar else { return };
        if b.glass {
            b.light_text = b.host.is_dark();
            b.tone_key.clear();
            return;
        }
        // Re-run only when what lies under the bar changed (file, fit mode, colour, size);
        // solid-colour desktops and every WallpaperStyle are handled in icons::ToneRequest.
        let (mw, mh) = (self.mon.right - self.mon.left, self.mon.bottom - self.mon.top);
        let req = icons::ToneRequest::current(shell::wallpaper_path(), mw, mh, b.h);
        if req.key == b.tone_key {
            return;
        }
        b.tone_key = req.key.clone();
        b.tone_gen += 1;
        if b.tone_gen == 1 {
            // Startup: decide before the first paint.
            b.light_text = crate::ui::bar::light_text_for(req.luminance(), None);
        } else {
            // Decode off the UI thread; the answer arrives as WM_APP_TONE.
            icons::spawn_tone(req, self.dock.fg, icons::WM_APP_TONE, b.tone_gen);
        }
    }

    pub(super) fn show_all(&self, show: bool) {
        if show && self.ui_hidden {
            return;
        }
        // (The desktop widgets rest while a game runs on another display, ADR-026.)
        crate::ui::desk::show(show && !self.staged());
        crate::ui::desktop::show(show);
        self.show_edges(show);
        // Down over an app in full screen (ADR-032) it shows without its glass and travel copy.
        let over = self.full_app.is_some() && self.main_bar_up();
        for h in self.shell_windows() {
            // The dock's glass stays hidden while the dock itself is (smart / auto-hide), the
            // menu bar while an app is fullscreen.
            let bar = self.bar.as_ref().is_some_and(|b| h == b.bg || h == b.fg || h == b.travel_hwnd);
            let away = bar && self.full_app.is_some() && !(over && self.bar.as_ref().is_some_and(|b| h == b.fg));
            let off = !show || (h == self.dock.bg && !self.dock_bg_visible) || away;
            unsafe {
                let _ = ShowWindow(h, if off { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
        }
        self.show_extras(show);
        self.status_watch(show && self.main_bar_up());
        if let Some(b) = &self.bar {
            b.publish_rect(show && self.main_bar_up());
            if !b.glass {
                unsafe {
                    let _ = ShowWindow(b.bg, SW_HIDE);
                }
            } else if show && self.full_app.is_none() {
                b.host.shown();
            }
        }
        // Glass shown again without a move or fade: Liquid Glass restarts the capture it let go.
        if show && self.dock_bg_visible {
            self.dock.host.shown();
        }
    }

    /// Only the menu bar's windows (an app going in or out of full screen).
    pub(super) fn show_bar(&self, show: bool) {
        if self.game_mode || (show && self.ui_hidden) {
            return;
        }
        let Some(b) = &self.bar else { return };
        unsafe {
            for h in [b.fg, b.travel_hwnd] {
                let _ = ShowWindow(h, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            let _ = ShowWindow(b.bg, if show && b.glass { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
        b.publish_rect(show);
        self.status_watch(show);
        if show && b.glass {
            b.host.shown();
        }
    }

    // Nothing renders in game mode: leaving it redraws everything (set_game_mode).
    /// The Dock's colours: the theme's, or the other look while its glass took that one from what
    /// is behind it. Contrast themes and solid glass keep the theme.
    pub(super) fn dock_pal(&self) -> Palette {
        let dark = self.dock.host.is_dark();
        if dark != self.pal.dark && self.pal.opaque.is_none() && !self.pal.hc {
            Palette::new(dark, self.cfg.glass_tint, self.cfg.accent)
        } else {
            self.pal
        }
    }

    pub(super) fn render_dock(&mut self) {
        // (The Dock visiting a free display during a game draws: ADR-025.)
        if self.game_mode && !self.guest_dock() {
            return;
        }
        let pal = self.dock_pal();
        self.dock.render(&self.gfx, &pal);
        // The render may have baked a new icon (fade-in): keep frames coming until it is done.
        if self.dock.icon_fading() {
            self.start_anim();
        }
    }

    pub(super) fn render_bar(&mut self) {
        if self.game_mode {
            return;
        }
        if let Some(b) = &mut self.bar {
            // Read again only after the workflow changed (not on every frame of the bar).
            if std::mem::take(&mut self.extras_dirty) {
                b.extras = self.wf.bar_extras();
                b.clock_dot = self.wf.clock_dot();
            }
            b.render(&self.gfx, &self.pal);
            if b.animating() {
                self.start_anim();
            }
        }
        // (Shell mode: where the main bar has the tray icons.)
        if self.bar_at.unwrap_or(0) == 0 {
            self.shell_tray_rects();
        }
        if !self.bars.is_empty() {
            self.render_others();
        }
    }

    pub(super) fn render_all(&mut self) {
        self.render_dock();
        self.render_bar();
    }

    /// (Nothing starts to move behind the lock screen: it does when the session is back.)
    pub(super) fn start_anim(&mut self) {
        if (!self.game_mode || self.guest_dock()) && !super::session::away() {
            ASKED.with(|a| a.set(true));
            if !ANIM.with(|a| a.replace(true)) {
                self.dock.reset_clock(PERIOD.with(|p| p.get()).as_secs_f32());
            }
        }
    }

    /// One animation frame. false = animation finished.
    pub(super) fn frame(&mut self) -> bool {
        if self.game_mode && !self.guest_dock() {
            return false;
        }
        // A Settings slider drag: its latest value, once per frame (not per mouse move).
        if let Some(a) = self.pending_setting.take() {
            self.apply_setting(a, false);
            self.refresh_settings(false);
        }
        // Where something moves in this frame: the fastest of those displays sets the pace (ADR-040).
        // First glass that turns light or dark, or takes the pointer's light: it is drawn with
        // the rest of the frame.
        let mut on: Vec<RECT> = crate::ui::liquid::step();
        self.pour_check();
        let (_, picked) = self.menu.frame(&self.gfx, &self.pal);
        if let Some(MenuEvent::Pick { cmd, data, secondary }) = picked {
            self.finish_pick(cmd, data, secondary);
        }
        // The Dock and its preview card, on their display. (While a faster one sets the pace, as often
        // as its own refresh.)
        let dock_mon = self.dock_space().0;
        let due = crate::ui::motion::due(&dock_mon);
        let near = self.preview.fade_step();
        self.pour_frame();
        let menu = self.menu.animating();
        if menu {
            on.extend(window_rect(self.menu.root.fg));
        }
        let panel = self.panel.fade_step(&self.gfx, &self.pal);
        if panel {
            on.extend(window_rect(self.panel.fg));
        }
        // Menu bar: the highlight capsule gliding / fading, titles fading in.
        let bars = self.tick_bars(&mut on);
        let fading = near || menu || panel || bars;
        let (moving, structure) = if due { self.dock.tick() } else { (false, false) };
        if structure {
            self.relayout_dock();
        }
        // Only redraw the dock when it moves itself (not while a menu fades).
        if due && (moving || structure || self.dock_was_moving) {
            self.render_dock();
        }
        if due {
            self.dock_was_moving = moving;
        }
        // (Not looked at in this frame: it may be moving.)
        let moving = moving || !due;
        if moving || near {
            on.push(dock_mon);
        }
        // Its picture sliding out on the display it was called away from.
        let ghost = self.ghost.as_mut().and_then(|g| g.step());
        on.extend(ghost);
        let moving = moving || ghost.is_some();
        // Hidden and at rest: switch the blur window off (no DWM blur work at all).
        if self.dock.fully_hidden() && self.dock_bg_visible {
            self.dock_bg_visible = false;
            unsafe {
                let _ = ShowWindow(self.dock.bg, SW_HIDE);
            }
        }
        // Away here: up on the display it was called to.
        if self.dock_goes.is_some() && self.dock.fully_hidden() {
            self.dock_arrive();
            return true;
        }
        // A visiting Dock that slid away goes back to the primary.
        if self.dock_away.is_some() && !self.revealed && self.dock.fully_hidden() {
            self.dock_home();
        }
        let mut genie = self.genie.active();
        if genie {
            for h in self.genie.step() {
                self.activate(h);
            }
            genie = self.genie.active();
            if !genie {
                // Done: get the capture view ready behind the (new) active window again.
                self.evaluate_cover();
                self.bar_fill(true);
                self.one_shot(TIMER_GPU_IDLE, 8000);
            }
        }
        // A fullscreen report that came in during the genie: decide now that it is gone (also
        // when it ended through abort()/cancel_all() rather than step()).
        if !genie {
            self.recheck_deferred_fullscreen();
        }
        let mission = self.mission_frame();
        if mission {
            on.extend(crate::ui::mission::on_displays());
        }
        // Notification banners sliding in, out or back after a swipe.
        let notes = crate::ui::notify::frame();
        if notes {
            on.push(self.home_space().0);
        }
        // (From one display to another it moves on both.)
        if genie {
            on.extend(self.genie.area().iter().flat_map(crate::ui::motion::displays_under));
        }
        if crate::ui::motion::follow(&on) {
            pace_frames(self.cfg.max_fps);
        }
        // What `step` changed and nothing above drew.
        let lit = crate::ui::liquid::settle();
        // The genie paces itself to the display (vsync) instead of the frame timer.
        VSYNC.with(|v| v.set(genie));
        moving || fading || genie || mission || notes || lit
    }

    /// Liquid Glass off and, when `liquid_glass` is on (and no game runs), on again (after a
    /// display or device reset, game mode). `liquid::start` keeps its parameters for that
    /// (`start_liquid` sets new ones).
    pub(super) fn restart_liquid(&mut self) {
        // (No capture while a game runs on another display either, ADR-026.)
        let next = self.renderer();
        let solid = FOR_SOLID.replace(next == Renderer::Solid);
        match next {
            // (Aroot may have started with solid surfaces: no parameters yet.)
            Renderer::Run if solid => self.start_liquid(),
            Renderer::Run => {
                crate::ui::liquid::restart();
            }
            _ => crate::ui::liquid::shutdown(),
        }
    }

    fn renderer(&self) -> Renderer {
        let on = self.cfg.liquid_glass && self._backdrop.is_some() && !super::session::remote();
        renderer(on, backdrop::solid(), self.game_mode || self.staged())
    }

    /// Reload Aroot changed `liquid_glass` / `glass_fps`: a new renderer with them (or none).
    /// In game mode nothing starts (no GPU): leaving it does this.
    pub(super) fn start_liquid(&mut self) {
        crate::ui::liquid::shutdown();
        // (Behind the lock screen nobody knows yet whether a game is in front.)
        if self.game_mode || self.staged() || super::session::away() {
            self.pend.liquid = true;
            return;
        }
        let next = self.renderer();
        FOR_SOLID.set(next == Renderer::Solid);
        if let (Renderer::Run, Some(b)) = (next, self._backdrop.as_ref()) {
            crate::ui::liquid::start(&b.compositor(), self.cfg.liquid_fps, false);
        }
    }

    /// The dock's liquid edge: only on real glass (not Reduce Transparency, solid or contrast
    /// themes), and never together with Liquid Glass (`edge_wanted`).
    pub(super) fn lens_wanted(&self) -> bool {
        use crate::ui::liquid;
        edge_wanted(self.cfg.dock_lens, self.pal.opaque.is_some(), liquid::active(), self.renderer(), liquid::expected(), self.staged())
    }

    /// After a display, power or DWM reset: composition visuals can come back empty and the liquid
    /// renderer's device may be gone. Both start over.
    pub(super) fn renew_glass(&mut self) {
        if let Some(b) = self._backdrop.as_ref() {
            b.rebuild_effects();
        }
        self.restart_liquid();
        if self.recover_glass() {
            self.retarget_location_hook();
        }
    }

    /// Give every glass host fresh composition objects (and the liquid renderer, if it runs).
    /// Liquid may have started or stopped meanwhile: the liquid edge follows. true = the edge
    /// was switched (retarget the location hook, check it again).
    pub(super) fn recover_glass(&mut self) -> bool {
        self.mission_gone();
        let bd = self._backdrop.as_ref();
        self.dock.host.recover(bd);
        if let Some(g) = &mut self.ghost {
            g.recover(bd);
        }
        if let Some(b) = &mut self.bar {
            b.host.recover(bd);
        }
        for e in &mut self.bars {
            e.bar.host.recover(bd);
        }
        self.menu.recover(bd);
        self.panel.host.recover(bd);
        self.preview.host.recover(bd);
        crate::ui::spotlight::recover(bd);
        crate::ui::capture::recover(bd);
        crate::ui::switcher::hide_now();
        crate::ui::dialog::recover(bd);
        crate::ui::desk::recover(bd);
        crate::ui::notify::recover(bd);
        crate::ui::perf::recover(bd);
        self.pour.recover(bd);
        self.genie.recover_glass(bd);
        let on = self.lens_wanted();
        self.dock.lens.set_enabled(on)
    }

    pub(super) fn apply_palette(&mut self) {
        let was = (self.pal.dark, self.pal.hc, self.pal.opaque.is_some());
        // Solid surfaces became glass again: the renderer first, the hosts take it with the palette.
        if !backdrop::solid() && FOR_SOLID.take() {
            self.start_liquid();
        }
        let lens_switched = self.set_palette();
        if backdrop::solid() && crate::ui::liquid::active() {
            // Every host is solid now: the renderer goes, and what it kept out of screen captures shows.
            crate::ui::liquid::shutdown();
            FOR_SOLID.set(true);
        }
        // The window colours under the bar and the wallpaper tone only depend on the appearance:
        // the steps of a Glass slider drag (one per frame lands here) don't redo them; its
        // release does.
        let appearance = !self.palette_drag || was != (self.pal.dark, self.pal.hc, self.pal.opaque.is_some());
        if lens_switched {
            self.retarget_location_hook();
            self.lens_check(true);
            self.start_anim();
        }
        if appearance {
            self.update_wallpaper_tone();
            self.bar_fill(true);
        }
        self.render_all();
        if self.panel.open {
            self.panel.refresh(&self.gfx, &self.pal);
        }
        self.menu.render(&self.gfx, &self.pal);
        self.refresh_settings(false);
    }

    /// The palette from the settings and the system appearance, handed to every surface
    /// (nothing redrawn here). true = the liquid edge was switched on or off.
    pub(super) fn set_palette(&mut self) -> bool {
        crate::ui::appearance::set_motion_override(self.cfg.reduce_motion);
        self.pal = Palette::new(want_dark(&self.cfg), self.cfg.glass_tint, self.cfg.accent);
        // File icons may differ between light and dark.
        self.stack.icons.clear();
        backdrop::set_tint(self.cfg.glass_tint);
        crate::ui::liquid::set_prism(self.cfg.glass_prism);
        crate::ui::apptile::set_style(self.cfg.icon_style);
        crate::ui::apptile::set_uniform(self.cfg.squircle_icons);
        crate::ui::appearance::set_highlight(self.cfg.highlight);
        shell::set_menu_theme(self.pal.dark);
        // Glass fallbacks (accent tint / solid fill when transparency is off) follow the theme.
        let dark = self.pal.dark;
        self.dock.host.set_dark(dark);
        self.each_bar(|b| b.host.set_dark(dark));
        self.menu.set_dark(dark);
        self.panel.host.set_dark(dark);
        self.preview.host.set_dark(dark);
        self.pour.set_dark(dark);
        self.genie.set_glass_dark(dark);
        crate::ui::spotlight::set_palette(&self.pal);
        crate::ui::capture::set_palette(&self.pal);
        crate::ui::dialog::set_palette(&self.pal);
        crate::ui::welcome::set_palette(&self.pal);
        crate::ui::desk::set_palette(&self.pal);
        crate::ui::desktop::set_palette(&self.pal);
        crate::ui::perf::set_palette(&self.pal);
        self.notify_palette();
        let on = self.lens_wanted();
        self.dock.lens.set_enabled(on)
    }

    /// `aroot --ui-hide N`: dock + menu bar off and their reserved space released, so
    /// screenshots and recorded click positions match a plain desktop. Back after N s.
    /// Nothing in game mode (everything is hidden already).
    pub(super) fn hide_ui(&mut self, secs: u32) {
        if self.game_mode {
            return;
        }
        self.ui_hidden = true;
        self.cancel_bar_drag();
        self.hide_tip();
        self.sync_strips();
        crate::ui::traffic_plate::suspend_all();
        self.close_menu(false);
        self.close_panel(false);
        self.fold_tray(true);
        self.close_preview();
        self.pour_end();
        self.kill(TIMER_PREVIEW);
        self.preview_wait = None;
        crate::ui::spotlight::hide_now();
        crate::ui::capture::hide_now();
        self.mission_gone();
        crate::ui::switcher::hide_now();
        self.show_all(false);
        unsafe {
            let _ = ShowWindow(self.dock.bg, SW_HIDE);
        }
        self.remove_appbars();
        self.one_shot(crate::features::TIMER_UI_SHOW, secs * 1000);
    }

    pub(super) fn restore_ui(&mut self) {
        if self.game_mode {
            // No AppBars mid-game: leaving game mode brings everything back.
            self.pend.restore_ui = true;
            return;
        }
        self.ui_hidden = false;
        self.register_appbars();
        self.layout_all();
        // Windows may have moved under the dock meanwhile (smart mode).
        self.cover = self.compute_cover();
        self.update_dock_visibility();
        self.show_all(true);
        self.render_all();
        self.start_anim();
        // `hide_ui` suspended the traffic light plates: back on the windows that want them.
        self.traffic_update(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn when_the_renderer_runs() {
        assert_eq!(renderer(true, false, false), Renderer::Run);
        assert_eq!(renderer(true, false, true), Renderer::Wait);
        assert_eq!(renderer(true, true, false), Renderer::Solid);
        assert_eq!(renderer(true, true, true), Renderer::Solid);
        assert_eq!(renderer(false, true, false), Renderer::Off);
    }

    #[test]
    fn the_edge_is_not_baked_for_a_moment() {
        let edge = |active, next, expected, guest| edge_wanted(true, false, active, next, expected, guest);
        // A game ended: the renderer starts in a moment. In full game mode nothing shows either.
        assert!(!edge(false, Renderer::Run, true, false));
        assert!(!edge(false, Renderer::Wait, true, false));
        assert!(!edge(true, Renderer::Run, true, false));
        // The Dock beside a game, the setting off, a renderer that can't start: DWM's glass stays.
        assert!(edge(false, Renderer::Wait, true, true));
        assert!(edge(false, Renderer::Off, true, false));
        assert!(edge(false, Renderer::Run, false, false));
        // Never on solid surfaces, nor when it is off.
        assert!(!edge_wanted(true, true, false, Renderer::Solid, true, false));
        assert!(!edge_wanted(false, false, false, Renderer::Off, true, false));
    }
}
