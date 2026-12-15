//! Desktop widgets (`ui/desk`): what the app hands them (settings, monitors, dates, events)
//! and what they ask of it (their menu, saving a moved widget, opening a panel).

use super::*;
use crate::config::{DeskItem, DeskKind, WidgetsDisplay};
use crate::ui::desk;

/// A widget's menu (data = its index in `DeskKind::ALL`).
pub(super) const CMD_DESK_REMOVE: u32 = 240;
/// Settings > Widgets.
pub(super) const CMD_DESK_EDIT: u32 = 241;
/// A widget's size (data = its index in `DeskKind::ALL` x 2 + 1 for medium).
pub(super) const CMD_DESK_SIZE: u32 = 242;

impl App {
    /// Every monitor: the primary first (under the menu bar and above the Dock's place, also
    /// while the Dock visits another monitor: the grid stays as it is), then the others whole.
    pub(super) fn desk_mons_all(&self) -> Vec<desk::Mon> {
        let mut area = self.mon;
        if let Some(b) = &self.bar {
            area.top = (b.y + b.h).max(area.top);
        }
        area.bottom -= (self.dock.geo.reserve() as f32 * self.scale / self.dock_space().1.max(0.5)) as i32;
        let mut v = vec![desk::Mon { area, s: self.scale }];
        v.extend(super::dock_visit::other_monitors(self.mon).into_iter().map(|(area, s)| desk::Mon { area, s }));
        v
    }

    /// Where widgets can be (`widgets_display`): the main display (macOS), every display, or
    /// one display by its device name (gone: the main display). The first is index 0.
    pub(super) fn desk_mons(&self) -> Vec<desk::Mon> {
        let all = self.desk_mons_all();
        match &self.cfg.widgets_display {
            WidgetsDisplay::All => all,
            WidgetsDisplay::Main => all.into_iter().take(1).collect(),
            WidgetsDisplay::Id(id) => {
                let rect = crate::system::shell::monitor_names().into_iter().find(|(_, n, _)| n.eq_ignore_ascii_case(id)).map(|(r, _, primary)| (r, primary));
                let pick = match rect {
                    // The main display keeps its menu bar and Dock insets.
                    Some((_, true)) | None => 0,
                    Some((r, false)) => all.iter().position(|m| m.area == r).unwrap_or(0),
                };
                all.get(pick).or(all.first()).copied().into_iter().collect()
            }
        }
    }

    /// Settings > Desktop & Dock: "Show widgets on" (0 = main, 1 = all, 2.. = the other
    /// displays in `monitor_names` order without the primary).
    pub(super) fn desk_display(&mut self, k: u8) {
        let want = match k {
            0 => WidgetsDisplay::Main,
            1 => WidgetsDisplay::All,
            k => match crate::system::shell::monitor_names().into_iter().filter(|m| !m.2).nth(k as usize - 2) {
                Some((_, id, _)) => WidgetsDisplay::Id(id),
                None => return,
            },
        };
        if want != self.cfg.widgets_display {
            self.cfg.widgets_display = want;
            self.save_cfg();
            self.desk_sync();
            self.desktop_sync();
            self.refresh_settings(false);
        }
    }

    /// The widgets as the settings and the monitors are now (startup, a display change,
    /// Reload, a widget added or removed).
    pub(super) fn desk_sync(&mut self) {
        let items: &[DeskItem] = if self.cfg.widgets { &self.cfg.widget_items } else { &[] };
        let events = if items.iter().any(|w| w.kind == DeskKind::Calendar) { self.wf.calendar_events() } else { Vec::new() };
        desk::sync(desk::Spec {
            items,
            style: self.cfg.widget_style,
            pal: &self.pal,
            bd: self._backdrop.as_ref(),
            mons: self.desk_mons(),
            events,
            visible: !self.game_mode && !self.ui_hidden && !self.staged(),
        });
        // Shell mode: desktop icons keep out of the widgets.
        crate::ui::desktop::set_widgets(desk::rects());
    }

    /// The clock's minute tick (and the end of game mode): time, date, upcoming dates.
    pub(super) fn desk_minute(&mut self) {
        let events = desk::has(DeskKind::Calendar).then(|| self.wf.calendar_events());
        desk::minute(events);
    }

    /// A widget's message (`desk::WM_APP_DESK`).
    pub(super) fn desk_message(&mut self, what: usize, lp: isize) {
        match (what, desk::kind_at(lp)) {
            (desk::DESK_MOVED, _) => {
                // The cells the widgets are in now; the list keeps its order.
                for c in desk::cells() {
                    if let Some(w) = self.cfg.widget_items.iter_mut().find(|w| w.kind == c.kind) {
                        *w = c;
                    }
                }
                self.save_cfg();
                crate::ui::desktop::set_widgets(desk::rects());
            }
            (desk::DESK_MENU, Some(kind)) => self.desk_menu(kind),
            // macOS opens the widget's app: here the panel that shows more of the same.
            (desk::DESK_OPEN, Some(DeskKind::Calendar | DeskKind::Month)) => self.open_panel(Seg::Clock),
            (desk::DESK_OPEN, Some(DeskKind::Batteries)) => self.open_panel(Seg::Battery),
            (desk::DESK_OPEN, Some(DeskKind::Clock)) => defer(|| {
                shell::shell_open("ms-clock:", None);
            }),
            _ => {}
        }
    }

    /// A widget's menu, at the pointer (macOS: the sizes, Remove Widget, Edit Widgets…).
    fn desk_menu(&mut self, kind: DeskKind) {
        if self.game_mode {
            return;
        }
        let k = DeskKind::ALL.iter().position(|x| *x == kind).unwrap_or(0) as isize;
        let now = self.cfg.widget_items.iter().find(|w| w.kind == kind).map(|w| w.size).unwrap_or_default();
        let mut items = vec![MenuItem::header(kind.title())];
        // The sizes it comes in, the current one ticked like macOS (a single size: disabled).
        let sizes = kind.sizes();
        for &size in sizes {
            let medium = (size == crate::config::DeskSize::Medium) as isize;
            items.push(MenuItem::new(size.title(), CMD_DESK_SIZE).data(k * 2 + medium).checked(size == now).enabled(sizes.len() > 1));
        }
        items.extend([MenuItem::sep(), MenuItem::new("Remove Widget", CMD_DESK_REMOVE).data(k), MenuItem::sep(), MenuItem::new("Edit Widgets…", CMD_DESK_EDIT)]);
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        self.close_panel(false);
        self.menu_ctx = Some(MenuCtx::DockBg);
        // On the widget's monitor at its scale.
        self.test_dry = false;
        let (mon, s) = self.space_at((p.x, p.y));
        self.menu.show(&self.gfx, &self.pal, items, (p.x, p.y), false, false, mon, s);
        self.start_anim();
    }

    /// A pick in a widget's menu. true = it was one of ours.
    pub(super) fn desk_command(&mut self, cmd: u32, data: isize) -> bool {
        match cmd {
            CMD_DESK_REMOVE => {
                if let Some(kind) = desk::kind_at(data) {
                    self.cfg.widget_items.retain(|w| w.kind != kind);
                    self.save_cfg();
                    self.desk_sync();
                    self.refresh_settings(false);
                }
            }
            CMD_DESK_EDIT => self.open_settings(crate::ui::settings::Pane::Widgets),
            CMD_DESK_SIZE => {
                let size = if data & 1 == 1 { crate::config::DeskSize::Medium } else { crate::config::DeskSize::Small };
                let kind = desk::kind_at(data >> 1);
                if let Some(w) = self.cfg.widget_items.iter_mut().find(|w| Some(w.kind) == kind && w.kind.sizes().contains(&size)) {
                    if w.size != size {
                        w.size = size;
                        self.save_cfg();
                        // The grid makes room: it keeps its cell if both fit, else the next free place.
                        self.desk_sync();
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Settings > Widgets: all of them on or off.
    pub(super) fn desk_toggle_all(&mut self) {
        self.cfg.widgets = !self.cfg.widgets;
        self.save_cfg();
        self.desk_sync();
    }

    /// Settings > Widgets: the style (Default / Dark / Clear / Tinted).
    pub(super) fn desk_style(&mut self, k: u8) {
        let style = crate::config::WidgetStyle::ALL[(k as usize).min(3)];
        if style != self.cfg.widget_style {
            self.cfg.widget_style = style;
            self.save_cfg();
            self.desk_sync();
        }
    }

    /// Settings > Widgets: one widget on (in the first free cell of the primary monitor) or off.
    pub(super) fn desk_toggle(&mut self, k: u8) {
        let Some(kind) = desk::kind_at(k as isize) else { return };
        if self.cfg.widget_items.iter().any(|w| w.kind == kind) {
            self.cfg.widget_items.retain(|w| w.kind != kind);
        } else {
            let (col, row) = desk::free_cell(&self.cfg.widget_items, &self.desk_mons());
            self.cfg.widget_items.push(DeskItem { kind, mon: 0, col, row, size: crate::config::DeskSize::Small });
        }
        self.save_cfg();
        self.desk_sync();
    }
}
