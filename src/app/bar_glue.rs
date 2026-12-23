//! Menu bar clicks and the status panels under it (Battery, Wi-Fi, Control Center, Calendar).

use super::*;

pub(super) fn panel_kind(seg: Seg) -> Option<PanelKind> {
    match seg {
        Seg::Battery => Some(PanelKind::Battery),
        Seg::Wifi => Some(PanelKind::Wifi),
        // The Focus item opens the Control Center on its Focus view (`open_panel_as`).
        Seg::Control | Seg::Focus => Some(PanelKind::Control),
        // aroot's own calendar (dates from the vault); Windows notifications are linked from it.
        Seg::Clock => Some(PanelKind::Calendar),
        _ => None,
    }
}

impl App {
    /// Read again which link reaches the internet and how far (network events and resume only):
    /// the menu bar icon follows the link that is up (a joined Wi-Fi without internet stays the
    /// Wi-Fi icon, a cable the Ethernet glyph, nothing = off), and the Wi-Fi panel lists the
    /// wired link. Also when the Wi-Fi strength crossed a step (`wifisignal`).
    pub(super) fn update_link(&mut self) {
        use crate::system::netlink::{self, Kind};
        let link = netlink::current();
        let level = netlink::level(link.is_some(), netlink::hint());
        let glyph = netlink::glyph(link.as_ref().map(|l| l.kind), netlink::up(), level, crate::system::wifisignal::arcs());
        let icon_changed = self.bar.as_ref().is_some_and(|b| b.net_level != level || b.glyph != glyph);
        if let Some(b) = &mut self.bar {
            b.net_level = level;
            b.glyph = glyph;
        }
        self.status_link();
        if link == self.link {
            if icon_changed {
                self.render_bar();
            }
            return;
        }
        self.panel.wired = link.as_ref().filter(|l| l.kind == Kind::Wired).map(|l| (l.name.clone(), l.speed.clone()));
        self.link = link;
        self.render_bar();
        self.settings_link();
        if self.panel.open {
            self.panel.refresh(&self.gfx, &self.pal);
            if self.panel.take_anim() {
                self.start_anim();
            }
        }
    }

    pub(super) fn bar_mouse(&mut self, msg: u32, x: f32) {
        // What is open hangs under this bar, not another display's (sliding along a bar only
        // switches its own items; a click on one moves the menu or panel here).
        let mine = self.bars.is_empty() || self.bar.as_ref().is_some_and(|b| b.active.is_some());
        if self.bar_drag.is_some() {
            return match msg {
                WM_MOUSEMOVE => self.drag_bar_item(x),
                WM_LBUTTONUP => self.end_bar_drag(true),
                _ => {}
            };
        }
        let seg = self.bar.as_ref().and_then(|b| b.seg_at(x));
        match msg {
            WM_MOUSEMOVE => {
                self.over_touched();
                self.tip_hover(seg);
            }
            WM_MOUSELEAVE => {
                self.hide_tip();
                self.over_left();
            }
            WM_LBUTTONDOWN if self.begin_bar_drag(seg, x) => return,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN => self.tip_clicked(),
            _ => {}
        }
        let Some(bar) = &mut self.bar else { return };
        match msg {
            WM_MOUSEMOVE => {
                if !bar.tracking {
                    bar.tracking = true;
                    Self::track_leave(bar.fg);
                }
                let _ = bar;
                // Tray apps hear nothing on hover: they are only messaged after a click (ADR-009).
                // A menu or status panel of the bar is open: sliding onto another item that opens
                // one switches at once (like macOS), menus and status panels alike, both ways.
                let cur = match (&self.menu_ctx, self.menu.is_open()) {
                    (Some(MenuCtx::Bar(c)), true) => Some(*c),
                    _ if self.panel.open => self.panel_seg,
                    _ => None,
                };
                if let (Some(cur), Some(s)) = (cur.filter(|_| mine), seg) {
                    if s != cur && (s.is_menu() || panel_kind(s).is_some()) {
                        self.switch_seg(s);
                    }
                }
            }
            WM_MOUSELEAVE => {
                bar.tracking = false;
                if bar.pressed.take().is_some() {
                    self.render_bar();
                }
            }
            // Tray icons: right button = the app's own menu. The chevron: which icons show.
            WM_RBUTTONDOWN => match seg {
                Some(s @ (Seg::Tray(_) | Seg::TrayHidden(_))) => {
                    bar.pressed = Some(s);
                    self.close_menu(false);
                    self.close_panel(false);
                    self.render_bar();
                }
                Some(s @ (Seg::TrayMore | Seg::Clock | Seg::Live)) => {
                    self.close_panel(false);
                    self.open_bar_menu(s);
                }
                _ => {}
            },
            WM_RBUTTONUP => {
                let p = bar.pressed.take();
                if let (Some(s @ (Seg::Tray(_) | Seg::TrayHidden(_))), true) = (seg, p == seg) {
                    self.tray_click(s, true);
                }
                self.render_bar();
            }
            WM_LBUTTONDOWN => match seg {
                Some(Seg::TrayMore) => self.toggle_tray_open(),
                Some(s) if s.is_menu() || panel_kind(s).is_some() => {
                    let menu_here = matches!(&self.menu_ctx, Some(MenuCtx::Bar(c)) if *c == s) && self.menu.is_open() && mine;
                    let panel_here = self.panel.open && self.panel_seg == Some(s) && mine;
                    let other_open = (self.menu.is_open() && matches!(self.menu_ctx, Some(MenuCtx::Bar(_)))) || self.panel.open;
                    if menu_here {
                        self.close_menu(true);
                    } else if panel_here {
                        self.close_panel(true);
                    } else if other_open {
                        self.switch_seg(s);
                    } else {
                        // Nothing of the bar open (a dock menu may be): open fresh.
                        self.close_menu(false);
                        if s.is_menu() {
                            self.open_seg_menu(s);
                        } else {
                            self.open_panel(s);
                        }
                    }
                }
                Some(s) => {
                    self.close_menu(false);
                    self.close_panel(false);
                    if let Some(b) = &mut self.bar {
                        b.pressed = Some(s);
                    }
                    self.render_bar();
                }
                None => {
                    self.close_menu(true);
                    self.close_panel(true);
                }
            },
            WM_LBUTTONUP => {
                let p = bar.pressed.take();
                if p.is_some() && p == seg {
                    match seg {
                        Some(Seg::Search) => self.toggle_spotlight(),
                        // Tray icon (in the bar or the expanded overflow): the app's main action (B12).
                        Some(s @ (Seg::Tray(_) | Seg::TrayHidden(_))) => self.tray_click(s, false),
                        _ => {}
                    }
                }
                self.render_bar();
            }
            _ => {}
        }
    }

    pub(super) fn open_panel(&mut self, seg: Seg) {
        // The Notification Center hangs under the clock too: re-anchored as itself.
        let nc = self.panel.open && self.panel_seg == Some(seg) && self.panel.kind == Some(PanelKind::Notifications);
        let Some(kind) = (if nc { Some(PanelKind::Notifications) } else { panel_kind(seg) }) else { return };
        self.open_panel_as(seg, kind);
    }

    /// Open panel `kind` under the bar item `seg` (the Notification Center: under the clock).
    pub(super) fn open_panel_as(&mut self, seg: Seg, kind: PanelKind) {
        // Nothing of ours appears over a game (a script's `--panel` would take its focus).
        if self.game_mode {
            return;
        }
        crate::ui::motion::prof_note(&format!("panel {seg:?} open"), Instant::now());
        if kind == PanelKind::Calendar {
            self.panel.set_calendar_events(self.wf.calendar_events());
            // The dates may have been read again: the clock dot too.
            self.extras_dirty = true;
        }
        self.bar_opens(seg);
        let (item, top) = match &self.bar {
            Some(bar) => (bar.seg_screen_span(seg), bar.y + bar.h + (4.0 * self.scale) as i32),
            // No menu bar (e.g. `--panel` with the bar disabled): top right of the primary monitor.
            None => ((self.mon.right, self.mon.right), self.mon.top + (8.0 * self.scale) as i32),
        };
        // Same panel again = only re-apply the geometry (DPI / display change); a different
        // one must not inherit the previous panel's pending refresh.
        if !self.panel.open || self.panel_seg != Some(seg) {
            self.kill(TIMER_PANEL_REFRESH);
        }
        self.panel_seg = Some(seg);
        if seg == Seg::Focus {
            self.panel.focus_view(&self.gfx, &self.pal);
        }
        self.center_opens();
        self.panel.show(&self.gfx, &self.pal, kind, item, top, self.mon, self.scale);
        // (A Wi‑Fi attempt that came along from the previous panel keeps its timeout.)
        if let Some(ms) = self.panel.want_refresh.take() {
            self.one_shot(TIMER_PANEL_REFRESH, ms);
        }
        self.render_bar();
        self.start_anim();
        // Slow data comes from worker threads (results via WM_APP_PANEL_ASYNC); the audio
        // change callbacks are registered just after the first frame.
        self.one_shot(TIMER_PANEL_LOAD, 30);
        if self.panel.needs_focus_watch() {
            self.one_shot(TIMER_PANEL_WATCH, 50);
        } else {
            self.kill(TIMER_PANEL_WATCH);
        }
    }

    pub(super) fn close_panel(&mut self, restore_focus: bool) {
        if !self.panel.open {
            return;
        }
        self.panel.hide();
        self.center_save();
        if self.game_mode {
            self.panel.finish_close();
        } else if self.panel.closing() {
            self.start_anim();
        }
        self.panel_seg = None;
        self.kill(TIMER_PANEL_LOAD);
        self.kill(TIMER_PANEL_REFRESH);
        self.kill(TIMER_PANEL_WATCH);
        self.bar_closes();
        if restore_focus {
            self.restore_focus();
        }
        self.render_bar();
        // The panel's watchers stopped: an open System Settings pane starts its own again.
        self.settings_rewatch();
    }

    pub(super) fn panel_mouse(&mut self, msg: u32, x: f32, y: f32) {
        self.panel.light(msg, x, y);
        match msg {
            WM_MOUSEMOVE => self.panel.on_move(&self.gfx, &self.pal, x, y),
            WM_LBUTTONDOWN => {
                if !self.panel.inside(x, y) {
                    self.close_panel(true);
                    return;
                }
                self.panel.on_down(&self.gfx, &self.pal, x, y);
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                let ext = if msg == WM_LBUTTONUP { self.panel.on_up(&self.gfx, &self.pal, x, y) } else { self.panel.on_rclick(&self.gfx, &self.pal, x, y) };
                if let Some(ms) = self.panel.want_refresh.take() {
                    self.one_shot(TIMER_PANEL_REFRESH, ms);
                }
                if let Some(e) = ext {
                    self.panel_ext(e);
                }
            }
            _ => {}
        }
        self.arm_bright();
        // A Control Center view change animates (bounded, only while the panel is open).
        if self.panel.take_anim() {
            self.start_anim();
        }
    }

    /// A brightness value waits to be sent (slider drag, keys, a throttled drag step): send it
    /// shortly (at most one call in flight; the worker applies only the newest value).
    pub(super) fn arm_bright(&mut self) {
        // (Everything the panel takes ends here: Edit Controls' changes are saved too.)
        self.center_save();
        if self.panel.pending_bright.is_some() && !self.bright_armed {
            self.bright_armed = true;
            self.one_shot(TIMER_PANEL_BRIGHT, 60);
        }
    }

    pub(super) fn panel_ext(&mut self, e: Ext) {
        match e {
            Ext::Uri(u) => {
                self.close_panel(false);
                shell::open_async(u, None);
            }
            Ext::Keys(k) => {
                self.close_panel(true);
                self.pending_keys = k;
                self.one_shot(TIMER_KEYS, 120);
            }
            Ext::Notify(r) => self.notify_request(r),
            Ext::Player(m) => {
                self.close_panel(false);
                self.show_player(&m);
            }
            Ext::Workflow(cmd) => {
                self.close_panel(false);
                let acts = self.wf.command(cmd, 0);
                self.apply_wf(acts);
            }
        }
    }
}
