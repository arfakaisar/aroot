//! Game mode: when a game is in front, and what entering / leaving it does (nothing runs
//! meanwhile; work that came in is replayed once from `Pending`).

use super::*;

pub(super) fn covers_monitor(h: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        let style = WINDOW_STYLE(GetWindowLongPtrW(h, GWL_STYLE) as u32);
        if IsZoomed(h).as_bool() && style.contains(WS_CAPTION) {
            return false;
        }
        let hmon = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

impl App {
    /// The genie is over (however it ended): re-check game mode for a fullscreen report it
    /// deferred, a little later, so a report caused by the overlay itself has been withdrawn.
    pub(super) fn recheck_deferred_fullscreen(&mut self) {
        if self.genie.take_deferred_fullscreen() {
            self.one_shot(TIMER_GAME1, 300);
        }
    }

    pub(super) fn evaluate_game_mode(&mut self) {
        let mut game = self.abn_fullscreen;
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() && !self.is_own(fg) && !sysinfo::is_shell_window(fg) {
                // A window's process can't change while the window exists: look its name up
                // once per foreground window (this runs on each focus change and twice after).
                let listed = match self.game_listed {
                    Some((h, l)) if h == fg.0 as isize && IsWindow(Some(fg)).as_bool() => l,
                    _ => {
                        // New foreground: its pid may have been reused since the last snapshot.
                        self.procs.begin_pass();
                        let l = self.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| self.cfg.is_game(&n.to_lowercase()));
                        self.game_listed = Some((fg.0 as isize, l));
                        l
                    }
                };
                if listed {
                    game = true;
                }
                if covers_monitor(fg) {
                    game = true;
                }
            } else if !fg.is_invalid() && sysinfo::is_shell_window(fg) {
                game = false;
            }
            if let Ok(q) = SHQueryUserNotificationState() {
                if q == QUNS_RUNNING_D3D_FULL_SCREEN || q == QUNS_PRESENTATION_MODE {
                    game = true;
                }
            }
        }
        if crate::util::debug() {
            let fg = unsafe { GetForegroundWindow() };
            log(&format!(
                "game-eval fg={:?} class={} own={} abn={} covers={} -> {}",
                fg.0,
                sysinfo::class_name(fg),
                self.is_own(fg),
                self.abn_fullscreen,
                covers_monitor(fg),
                game
            ));
        }
        self.set_game_mode(game);
    }

    pub(super) fn set_game_mode(&mut self, on: bool) {
        if on == self.game_mode {
            return;
        }
        self.game_mode = on;
        GAME.store(on, Ordering::Relaxed);
        self.wf.set_game_mode(on);
        if on {
            // Game in front: hide everything & stop drawing (0 CPU / 0 GPU). The genie ends
            // without bringing a restoring window forward (never in front of the game), and its
            // snapshots go: windows can change or move while the game runs.
            self.genie.abort();
            self.genie.clear_cache();
            // No wallpaper bakes while a game runs (one asked for meanwhile runs afterwards).
            self.dock.lens.set_paused(true);
            // A deferred fullscreen report is decided now (game mode is on).
            let _ = self.genie.take_deferred_fullscreen();
            // No GPU device while a game runs (nor screen capture, nor capture exclusion).
            self.genie.release_gpu();
            crate::ui::liquid::shutdown();
            self.close_preview();
            self.preview_wait = None;
            // A menu shortcut waiting to be sent (TIMER_KEYS) would reach the game: drop it.
            self.pending_keys.clear();
            // Nothing of ours wakes up while the game runs: the fill/move/desktop-switch timers
            // would only hit early returns.
            // The clock too: the bar isn't seen, and leaving game mode sets it again.
            for t in [TIMER_REVEAL, TIMER_CONCEAL, TIMER_PREVIEW, TIMER_PREVIEW_HIDE, TIMER_KEYS, TIMER_FILL, TIMER_FILL2, TIMER_FILL3, TIMER_FILL_CHECK, TIMER_MOVE_END, TIMER_VDSWITCH, TIMER_LOCATION, TIMER_CLOCK] {
                self.kill(t);
            }
            self.pending_setting = None;
            self.fill.move_end = 0;
            if std::mem::take(&mut self.vd.on) {
                if let Some(b) = &mut self.bar {
                    b.set_travel(false);
                }
            }
            self.retarget_location_hook();
            self.fill.sig.clear();
            if let Some(b) = &mut self.bar {
                b.set_fill(None, true);
            }
            self.close_menu(false);
            self.menu.hide_now();
            crate::ui::spotlight::hide_now();
            self.dock_keyboard(false);
            self.close_settings();
            crate::ui::dialog::close_all();
            self.close_strip();
            self.close_panel(false);
            self.panel.finish_close();
            self.fly.stop();
            self.kill(TIMER_FLYOUT);
            ANIM.with(|a| a.set(false));
            self.dock.on_leave();
            self.show_all(false);
            self.register_hotkeys(false);
        } else {
            // What came in while the game ran, each once; then one pass of everything below
            // (liquid edge, fill, app name, render).
            let p = std::mem::take(&mut self.pend);
            let rescan = p.rescan | RESCAN_PENDING.swap(false, Ordering::Relaxed);
            if p.display {
                set_frame_period(self.cfg.max_fps);
                self.genie.reset_gpu_failures();
                if let Some(b) = self._backdrop.as_ref() {
                    b.rebuild_effects();
                }
            }
            if p.taskbar {
                self.register_appbars();
            }
            if p.restore_ui {
                self.ui_hidden = false;
                self.register_appbars();
            }
            if p.display || p.restore_ui {
                // Also places the AppBars.
                self.layout();
                crate::system::tray::set_icon_px((16.0 * self.scale).round() as i32);
            } else if p.appbars || p.taskbar {
                self.set_appbar_positions();
            }
            let mut tone = p.display || p.restore_ui;
            if p.look {
                let look = crate::ui::appearance::refresh();
                let solid = backdrop::refresh_solid();
                if look || solid || want_dark(&self.cfg) != self.pal.dark {
                    self.set_palette();
                    tone = true;
                }
            }
            if p.wallpaper {
                self.dock.lens.wallpaper_changed();
                tone = true;
            }
            if tone {
                self.update_wallpaper_tone();
            }
            if p.icons {
                self.dock.collect_icons();
            }
            if p.lens {
                self.dock.lens.collect();
            }
            if rescan {
                self.scan_windows();
            }
            if p.tray {
                self.refresh_tray();
            }
            // Stay the first Shell_TrayWnd (foreground changes during the game didn't ask).
            crate::system::tray::reassert();
            if p.taskbar {
                self.one_shot(TIMER_RESCAN, 500);
            }
            self.update_app_name();
            self.register_hotkeys(true);
            // Recover the glass either way: `shutdown` took the brushes, and if Liquid can't
            // come back the hosts fall back to the DWM effect graph.
            if p.liquid {
                self.start_liquid();
            } else {
                self.restart_liquid();
            }
            self.recover_glass();
            self.revealed = false;
            self.dock.lens.set_paused(false);
            self.lens_check(true);
            self.cover = self.compute_cover();
            self.retarget_location_hook();
            self.bar_fill(true);
            // Status items may have expired and dates moved on while the bar was away.
            self.arm_clock();
            self.wf.minute_tick();
            self.extras_dirty = true;
            // No intro slide here: after every fullscreen video or game it read as a glitch.
            // The dock is simply back, as on macOS when leaving full screen.
            self.update_dock_visibility();
            self.render_all();
            self.show_all(true);
            self.start_anim();
        }
    }
}
