//! Desktop widgets (`ui/desk`): what the app hands them (settings, monitors, dates, events)
//! and what they ask of it (their menu, saving a moved widget, opening a panel).

use super::*;
use crate::config::{DeskItem, DeskKind, DeskSize, WidgetDim, WidgetsDisplay};
use crate::system::controls::Res;
use crate::ui::desk;
use crate::ui::settings::Pane;

/// A widget's menu (data = its `desk::widget_code`).
pub(super) const CMD_DESK_REMOVE: u32 = 240;
/// Settings > Widgets.
pub(super) const CMD_DESK_EDIT: u32 = 241;
/// A widget's size (data = its `desk::widget_code` with that size).
pub(super) const CMD_DESK_SIZE: u32 = 242;
/// A widget's own options.
pub(super) const CMD_DESK_OPTIONS: u32 = 243;
/// Where the weather comes from (Open-Meteo's page).
pub(super) const CMD_DESK_SOURCE: u32 = 244;

/// Widgets there can be (as many lines config.ini is read with).
const WIDGETS_MAX: usize = crate::config::WIDGETS_MAX;

impl App {
    /// Every monitor: the primary first (under the menu bar and above the Dock's place, also
    /// while the Dock visits another monitor: the grid stays as it is), then the others (under their
    /// own menu bar, with one on every display).
    pub(super) fn desk_mons_all(&self) -> Vec<desk::Mon> {
        let mut area = self.mon;
        if let Some(b) = &self.bar {
            area.top = (b.y + b.h).max(area.top);
        }
        // (With a display of its own for good the Dock takes its place there. One that moves
        // between displays leaves the widgets where they are.)
        let reserve = self.dock.geo.reserve();
        let own = self.dock_own.filter(|_| self.cfg.dock_display != DockDisplay::Follow);
        if own.is_none() {
            area.bottom -= (reserve as f32 * self.scale / self.dock_space().1.max(0.5)) as i32;
        }
        let mut v = vec![desk::Mon { area, s: self.scale }];
        v.extend(super::dock_visit::other_monitors(self.mon).into_iter().map(|(m, s)| {
            let dock = if own.is_some_and(|o| o.0 == m) { reserve } else { 0 };
            desk::Mon { area: RECT { top: self.under_bar(&m), bottom: m.bottom - dock, ..m }, s }
        }));
        v
    }

    /// Where widgets can be (`widgets_display`): the main display (macOS), every display, or
    /// one display by its id (gone: the main display). The first is index 0.
    pub(super) fn desk_mons(&self) -> Vec<desk::Mon> {
        let all = self.desk_mons_all();
        match &self.cfg.widgets_display {
            WidgetsDisplay::All => all,
            WidgetsDisplay::Main => all.into_iter().take(1).collect(),
            WidgetsDisplay::Id(id) => {
                let rect = crate::system::topology::find(id).map(|d| (d.rect, d.primary));
                let pick = match rect {
                    // The main display keeps its menu bar and Dock insets.
                    Some((_, true)) | None => 0,
                    Some((r, false)) => all.iter().position(|m| m.area.left == r.left && m.area.right == r.right && m.area.top >= r.top && m.area.bottom <= r.bottom).unwrap_or(0),
                };
                all.get(pick).or(all.first()).copied().into_iter().collect()
            }
        }
    }

    /// Settings > Desktop & Dock: "Show widgets on" (0 = main, 1 = all, 2.. = the other
    /// displays, `topology::others`).
    pub(super) fn desk_display(&mut self, k: u8) {
        let want = match k {
            0 => WidgetsDisplay::Main,
            1 => WidgetsDisplay::All,
            k => match crate::system::topology::others().get(k as usize - 2) {
                Some(d) => WidgetsDisplay::Id(d.key()),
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
        let events = if items.iter().any(|w| shows_dates(w.kind)) { self.wf.calendar_events() } else { Vec::new() };
        desk::sync(desk::Spec {
            items,
            style: self.cfg.widget_style,
            dim: self.cfg.widget_dim,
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
        let events = DeskKind::ALL.into_iter().any(|k| shows_dates(k) && desk::has(k)).then(|| self.wf.calendar_events());
        desk::minute(events);
        self.desk_gallery();
    }

    /// Worker results: the media session's news for the Now Playing widget.
    pub(super) fn desk_results(&mut self, results: &[Res]) {
        let media = results.iter().rev().find_map(|r| match r {
            Res::Media(m) => Some(m.clone()),
            _ => None,
        });
        if let Some(m) = media {
            desk::media(m);
            self.desk_gallery();
        }
    }

    /// Settings > Widgets is open: its previews show what the widgets show now.
    pub(super) fn desk_gallery(&mut self) {
        if !self.settings.as_ref().is_some_and(|s| s.pane == Pane::Widgets) {
            return;
        }
        let events = self.wf.calendar_events();
        if let Some(st) = &mut self.settings {
            st.live.desk = desk::Preview::read(self.cfg.widget_style, events);
        }
        self.refresh_settings(false);
    }

    /// A widget's message (`desk::WM_APP_DESK`).
    pub(super) fn desk_message(&mut self, what: usize, lp: isize) {
        // (The list may have changed while the message was on its way.)
        let widget = desk::widget_at(lp).filter(|(n, kind, _)| self.cfg.widget_items.get(*n).is_some_and(|w| w.kind == *kind));
        match what {
            desk::DESK_MOVED => {
                take_cells(&mut self.cfg.widget_items, &desk::cells());
                self.save_cfg();
                crate::ui::desktop::set_widgets(desk::rects());
            }
            desk::DESK_BT => {
                desk::bluetooth();
                self.desk_gallery();
            }
            desk::DESK_WEATHER => {
                desk::weather_news();
                self.desk_gallery();
            }
            desk::DESK_TASKS => {
                desk::tasks_news(lp == 1);
                self.desk_gallery();
            }
            desk::DESK_EDITED => self.desk_edited(),
            desk::DESK_MENU => {
                if let Some((n, kind, size)) = widget {
                    self.desk_menu(n, kind, size);
                }
            }
            desk::DESK_OPEN => {
                if let Some((n, kind, _)) = widget {
                    self.desk_open(n, kind);
                }
            }
            _ => {}
        }
    }

    /// A widget was clicked. macOS opens its app: here the panel that shows more of the same, or
    /// the file or page it is about; one that isn't set up yet opens its options.
    fn desk_open(&mut self, n: usize, kind: DeskKind) {
        match kind {
            DeskKind::Calendar | DeskKind::Month => self.with_bar(self.bar_here(), |a| a.open_panel(Seg::Clock)),
            DeskKind::Batteries => self.with_bar(self.bar_here(), |a| a.open_panel(Seg::Battery)),
            DeskKind::NowPlaying => self.with_bar(self.bar_here(), |a| a.open_panel(Seg::Control)),
            DeskKind::Clock => shell::open_async("ms-clock:", None),
            DeskKind::Weather => match self.cfg.widget_items[n].opt.at {
                // (Waiting for the next try: now.)
                Some(at) if desk::no_weather(at) => desk::retry_weather(),
                _ => self.desk_options(n, kind),
            },
            DeskKind::Reminders => {
                let file = self.cfg.widget_items[n].opt.file.clone();
                if file.is_empty() {
                    self.desk_options(n, kind);
                    return;
                }
                // Looks at the disk (a share may be gone): on a worker.
                let (id, was) = (self.cfg.widget_items[n].id(), self.cfg.widget_items[n].opt.clone());
                let opened = std::thread::Builder::new().name("aroot-note".into()).spawn(move || {
                    if std::path::Path::new(&file).is_file() {
                        // (The widget may say it is gone: its drive came back unnoticed.)
                        crate::features::tasks::wake();
                        crate::features::projects::open_note(&file);
                    } else {
                        desk::choose_note(id, &was);
                    }
                });
                if let Err(e) = opened {
                    log(&format!("widgets: the note was not opened: {e}"));
                }
            }
        }
    }

    /// Edit <widget>…: its own options, next to it.
    fn desk_options(&mut self, n: usize, kind: DeskKind) {
        let Some(w) = self.cfg.widget_items.get(n).filter(|w| w.kind == kind) else { return };
        if self.game_mode {
            return;
        }
        if kind == DeskKind::Reminders {
            desk::choose_note(w.id(), &w.opt);
            return;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let (mon, s) = self.space_at((p.x, p.y));
        desk::open_editor(w, &self.pal, mon, s);
    }

    /// Options were chosen for widgets: saved and shown.
    fn desk_edited(&mut self) {
        if take_edits(&mut self.cfg.widget_items, desk::take_edits()) {
            self.save_cfg();
            self.desk_sync();
            self.desk_gallery();
        }
    }

    /// Game mode ends, nothing is laid out yet: a drop or a choice whose message came after it
    /// began (`app_message_in_game`) counts now. true = `desk_sync` once everything shows.
    pub(super) fn desk_catch_up(&mut self) -> bool {
        let moved = take_cells(&mut self.cfg.widget_items, &desk::cells());
        let edited = take_edits(&mut self.cfg.widget_items, desk::take_edits());
        if moved || edited {
            self.save_cfg();
        }
        edited
    }

    /// The Open dialog for a note: never while a game runs, here or on another display.
    pub(super) fn desk_dialog(&self) {
        crate::system::pick::allow(!self.game_mode && !self.staged());
    }

    /// A widget's menu, at the pointer (macOS: the sizes, Remove Widget, Edit Widgets…).
    fn desk_menu(&mut self, n: usize, kind: DeskKind, shown: DeskSize) {
        if self.game_mode {
            return;
        }
        let w = &self.cfg.widget_items[n];
        let (now, code) = (w.size, |z| desk::widget_code(n, kind, z));
        // Two of a kind are told apart by their city.
        let title = if w.opt.city.is_empty() { kind.title().to_string() } else { format!("{}: {}", kind.title(), w.opt.city) };
        let mut items = vec![MenuItem::header(title)];
        // The sizes it comes in, the current one ticked like macOS (a single size, or no room for
        // it: disabled).
        let sizes = kind.sizes();
        let mons = self.desk_mons();
        for &size in sizes {
            let room = size == now || desk::resize(&self.cfg.widget_items, n, size, &mons).is_some();
            items.push(MenuItem::new(size.title(), CMD_DESK_SIZE).data(code(size)).checked(size == now).enabled(sizes.len() > 1 && room));
        }
        items.push(MenuItem::sep());
        if kind.has_options() {
            items.push(MenuItem::new(format!("Edit “{}”…", kind.title()), CMD_DESK_OPTIONS).data(code(shown)));
        }
        items.push(MenuItem::new("Remove Widget", CMD_DESK_REMOVE).data(code(shown)));
        if kind == DeskKind::Weather {
            items.extend([MenuItem::sep(), MenuItem::new("Weather Data by Open-Meteo.com", CMD_DESK_SOURCE)]);
        }
        items.extend([MenuItem::sep(), MenuItem::new("Edit Widgets…", CMD_DESK_EDIT)]);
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
        let widget = || desk::widget_at(data).filter(|(n, kind, _)| self.cfg.widget_items.get(*n).is_some_and(|w| w.kind == *kind));
        match cmd {
            CMD_DESK_REMOVE => {
                if let Some((n, _, _)) = widget() {
                    self.desk_take(n);
                    self.refresh_settings(false);
                }
            }
            CMD_DESK_EDIT => self.open_settings(Pane::Widgets),
            CMD_DESK_SIZE => {
                if let Some((n, kind, size)) = widget().filter(|(_, kind, size)| kind.sizes().contains(size)) {
                    let new = desk::resize(&self.cfg.widget_items, n, size, &self.desk_mons());
                    self.desk_put(kind, new);
                    self.refresh_settings(false);
                }
            }
            CMD_DESK_OPTIONS => {
                if let Some((n, kind, _)) = widget() {
                    self.desk_options(n, kind);
                }
            }
            CMD_DESK_SOURCE => shell::open_async(desk::OPEN_METEO, None),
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
            self.desk_gallery();
        }
    }

    /// Settings > Widgets: when they dim (Automatically / Always / Never).
    pub(super) fn desk_dim(&mut self, k: u8) {
        let dim = WidgetDim::ALL[(k as usize).min(2)];
        if dim != self.cfg.widget_dim {
            self.cfg.widget_dim = dim;
            self.save_cfg();
            self.desk_sync();
        }
    }

    /// The gallery's +: another widget `k` (its index in `DeskKind::ALL`) on the desktop in size
    /// `z`, in the first free place. Without room for it nothing changes and the gallery says so.
    pub(super) fn desk_add(&mut self, k: u8, z: u8) {
        let Some((_, kind, size)) = desk::widget_at((k as isize) << 4 | z as isize) else { return };
        if !kind.sizes().contains(&size) {
            return;
        }
        let items = &self.cfg.widget_items;
        let place = if items.len() < WIDGETS_MAX { desk::free_place(items, size, &self.desk_mons()) } else { None };
        let new = place.map(|(mon, col, row)| items.iter().cloned().chain([DeskItem::new(kind, mon, col, row, size)]).collect());
        self.desk_put(kind, new);
    }

    /// The widgets as they should be now; None = there was no room for the one of `kind`.
    fn desk_put(&mut self, kind: DeskKind, new: Option<Vec<DeskItem>>) {
        if let Some(st) = &mut self.settings {
            st.live.desk_full = new.is_none().then_some(kind);
        }
        let Some(new) = new else { return };
        if new != self.cfg.widget_items || !self.cfg.widgets {
            self.cfg.widget_items = new;
            // Adding one while they are all off: it should be seen.
            self.cfg.widgets = true;
            self.save_cfg();
            self.desk_sync();
        }
    }

    /// The gallery's −: the last added widget `k` of size `z`.
    pub(super) fn desk_remove(&mut self, k: u8, z: u8) {
        let Some((_, kind, size)) = desk::widget_at((k as isize) << 4 | z as isize) else { return };
        if let Some(n) = self.cfg.widget_items.iter().rposition(|w| w.kind == kind && w.size == size) {
            self.desk_take(n);
        }
    }

    /// Take widget `n` off the desktop.
    fn desk_take(&mut self, n: usize) {
        if let Some(st) = &mut self.settings {
            st.live.desk_full = None;
        }
        self.cfg.widget_items.remove(n);
        self.save_cfg();
        self.desk_sync();
    }
}

/// The cells the widgets are in now; the list keeps its order. true = there is a new one.
fn take_cells(items: &mut [DeskItem], now: &[DeskItem]) -> bool {
    let mut any = false;
    for w in items {
        if let Some(c) = now.iter().find(|c| c.id() == w.id() && (c.mon, c.col, c.row) != (w.mon, w.col, w.row)) {
            (w.mon, w.col, w.row) = (c.mon, c.col, c.row);
            any = true;
        }
    }
    any
}

/// The choices `edits` for the widgets they were made for. One that was changed or removed since
/// keeps what it has. true = there is a new one.
fn take_edits(items: &mut [DeskItem], edits: Vec<desk::Edit>) -> bool {
    let mut any = false;
    for e in edits {
        if let Some(w) = items.iter_mut().find(|w| w.id() == e.id && w.opt == e.was) {
            w.opt = e.opt;
            any = true;
        }
    }
    any
}

/// Shows the upcoming dates (Month: as dots).
fn shows_dates(kind: DeskKind) -> bool {
    matches!(kind, DeskKind::Calendar | DeskKind::Month)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DeskOpt;

    #[test]
    fn a_choice_and_a_drop_go_to_their_own_widget() {
        let new = || DeskItem::new(DeskKind::Reminders, 0, 0, 0, DeskSize::Small);
        let edit = |w: &DeskItem, f: &str| desk::Edit { id: w.id(), was: w.opt.clone(), opt: DeskOpt { file: f.into(), ..Default::default() } };
        let mut items = vec![new(), new(), new()];
        let mut shown = items.clone();
        let (first, second) = (edit(&items[0], "a.md"), edit(&items[1], "b.md"));
        // The first one was removed while the dialog was open: its twins stay as they are.
        items.remove(0);
        assert!(!take_edits(&mut items, vec![first]));
        assert!(items.iter().all(|w| w.opt == DeskOpt::default()));
        assert!(take_edits(&mut items, vec![second]));
        assert_eq!((items[0].opt.file.as_str(), items[1].opt.file.as_str()), ("b.md", ""));
        // Two that start from the same: the first one counts.
        let (c, late) = (edit(&items[0], "c.md"), edit(&items[0], "late.md"));
        assert!(take_edits(&mut items, vec![c, late]) && items[0].opt.file == "c.md");
        // Cells, with the removed widget still among those on screen.
        assert!(!take_cells(&mut items, &shown));
        (shown[0].col, shown[2].col) = (7, 3);
        assert!(take_cells(&mut items, &shown));
        assert_eq!((items[0].col, items[1].col, items[0].opt.file.as_str()), (0, 3, "c.md"));
    }
}
