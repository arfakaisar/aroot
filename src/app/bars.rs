//! The menu bar on every display (`menubar_displays = all`, ADR-028; vault: Architecture/Menu Bar
//! over Windows). The main bar stays `App::bar`, on the display the Dock lives on. Every other
//! display gets an `ExtraBar`: its own windows, scale, AppBar, fill and tone. With `main` the list
//! is empty and nothing here runs.
//!
//! Code that works on "the bar" (clicks, menus, panels, the fill) keeps using `self.bar`,
//! `self.mon`, `self.scale` and `self.fill`: `with_bar(k, ..)` swaps bar `k` in for the length of
//! one call (0 = the main bar, k = `bars[k - 1]`). What every bar shows alike goes along with
//! each swap and each render (`Bar::share_from`).
//!
//! As macOS with "Displays have separate Spaces": each bar names the app in front on its own
//! display, every bar has all status items, the bars of displays not in use are dimmed, and the
//! menus of a dimmed bar are its own display's app's.
//!
//! Which displays get a bar, which bar shows, is dimmed or takes the keyboard is decided by the
//! pure functions at the top (unit tested: a display can't be plugged in by a test).

use super::game_mode::{front_monitor, monitor_rect, on_monitor};
use super::*;
use crate::config::BarDisplays;
use crate::system::fullscreen;

/// A new bar's display is looked at for a fullscreen app only after this: until its AppBar cut the
/// work area, a maximized frameless window fills the whole display too.
const SETTLE: Duration = Duration::from_millis(700);

/// The menu bar of a display other than the main one.
pub(super) struct ExtraBar {
    pub bar: Bar,
    pub mon: RECT,
    pub scale: f32,
    fill: FillState,
    /// The app in full screen on this display (its bar is away meanwhile).
    pub full: Option<isize>,
    /// On screen, whenever Aroot's windows are at all.
    shown: bool,
    /// Made or moved here at this moment, and not looked at since (`SETTLE`).
    fresh: Option<Instant>,
}

// ---------------------------------------------------------------- decisions (pure)

/// The displays (rect, scale) that get a bar of their own: every one but the main bar's (`home`),
/// and none that a game covers (ADR-026). Left to right, at most `MAX_BARS` with the main one.
fn wanted(setting: BarDisplays, displays: &[(RECT, f32)], home: RECT, game: &dyn Fn(&RECT) -> bool) -> Vec<(RECT, f32)> {
    if setting != BarDisplays::All {
        return Vec::new();
    }
    let mut v: Vec<(RECT, f32)> = Vec::new();
    for &(r, s) in displays {
        if r != home && r.right > r.left && r.bottom > r.top && !game(&r) && !v.iter().any(|o| o.0 == r) {
            v.push((r, s));
        }
    }
    v.sort_by_key(|(r, _)| (r.left, r.top));
    v.truncate(crate::ui::bar::MAX_BARS - 1);
    v
}

/// Which bar there is now (by its display) serves which wanted display: the one already there,
/// else one whose display is gone or changed its size, else a new one (None).
fn assign(have: &[RECT], want: &[RECT]) -> Vec<Option<usize>> {
    let mut out: Vec<Option<usize>> = want.iter().map(|w| have.iter().position(|h| h == w)).collect();
    let mut spare: Vec<usize> = (0..have.len()).rev().filter(|i| !out.contains(&Some(*i))).collect();
    for o in out.iter_mut().filter(|o| o.is_none()) {
        *o = spare.pop();
    }
    out
}

/// The app in full screen on a display: `holds` = the one there was, if it still fills the
/// display; `front` = the window in front, when it is on this display, and whether it fills it.
/// Working on another display leaves full screen alone; another window in front here ends it.
pub(super) fn full_next(holds: Option<isize>, front: Option<(isize, bool)>) -> Option<isize> {
    match front {
        Some((h, true)) => Some(h),
        Some((_, false)) => None,
        None => holds,
    }
}

/// Does a display's bar show? Not over an app in full screen there, nor under the black cover of
/// a display that is off while unused (`blank.rs`). `over` = down over that app (ADR-032).
fn shows(full: bool, over: bool, covered: bool) -> bool {
    (!full || over) && !covered
}

/// The bar of the display in use (0 = the main one), None = that display has none (a game's).
fn bar_on(display: &RECT, home: &RECT, extras: &[RECT]) -> Option<usize> {
    if display == home {
        return Some(0);
    }
    extras.iter().position(|e| e == display).map(|i| i + 1)
}

/// Where bar `k` is while bar `at` is in place (`with_bar`; 0 = the main bar): its index in
/// `App::bars`, None = in place. The main bar waits in the slot of the one that took its place.
fn place_of(k: usize, at: usize) -> Option<usize> {
    match k {
        _ if k == at => None,
        0 => Some(at - 1),
        _ => Some(k - 1),
    }
}

/// Is bar `k` dimmed? Not on the display in use, nor while one of its items is open.
fn dims(k: usize, active: Option<usize>, item_open: bool) -> bool {
    active != Some(k) && !item_open
}

/// The bar Ctrl+Alt+F2 opens: the display in use's. None if that one is away for an app in full
/// screen; a display without a bar leaves it to the first one that shows.
fn key_bar(active: Option<usize>, shown: &[bool]) -> Option<usize> {
    match active {
        Some(k) => shown.get(k).copied().unwrap_or(false).then_some(k),
        None => shown.iter().position(|&s| s),
    }
}

/// `WM_APP_TONE`'s lParam: the bar's slot and its generation (the main bar's is the generation
/// alone).
fn tone_id(slot: usize, gen: isize) -> isize {
    (slot as isize) << 32 | (gen & 0xFFFF_FFFF)
}

fn tone_slot(id: isize) -> (usize, isize) {
    ((id >> 32) as usize, id & 0xFFFF_FFFF)
}

// ---------------------------------------------------------------- windows

/// A menu bar's windows (`mod.rs::new` for the main one, `sync_bars` for the others): glass,
/// content, and the travel copy.
pub(super) unsafe fn new_bar(gfx: &Gfx, bd: Option<&Backdrop>, dark: bool) -> Result<Bar> {
    let ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
    let mut host = GlassHost::new(bd, create(ex, None, ROLE_BAR_BG, false)?, dark);
    host.set_look(backdrop::Look::Bar);
    host.set_adaptive(true);
    let fg = create(WS_EX_LAYERED, Some(host.hwnd), ROLE_BAR_FG, false)?;
    let mut b = Bar::new(gfx, host, fg)?;
    // Travel copy: owned (never in Alt-Tab or Task View) by a hidden window that is no
    // glass host (Liquid Glass would exclude it from capture), and not a tool window.
    let owner = create(WINDOW_EX_STYLE(0), None, ROLE_BAR_TRAVEL, false)?;
    let travel = create(WS_EX_LAYERED | WS_EX_TRANSPARENT, Some(owner), ROLE_BAR_TRAVEL, false)?;
    let ex = GetWindowLongW(travel, GWL_EXSTYLE) as u32;
    SetWindowLongW(travel, GWL_EXSTYLE, (ex & !WS_EX_TOOLWINDOW.0) as i32);
    shell::include_in_peek(travel);
    b.travel_hwnd = travel;
    Ok(b)
}

/// Show or hide a bar's windows (the glass only with a glass background).
fn show_windows(b: &Bar, on: bool) {
    unsafe {
        // (Over an app in full screen only the bar itself: it has a face of its own there.)
        let _ = ShowWindow(b.fg, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
        let _ = ShowWindow(b.travel_hwnd, if on && !b.over { SW_SHOWNOACTIVATE } else { SW_HIDE });
        let _ = ShowWindow(b.bg, if on && b.glass && !b.over { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
    b.publish_rect(on);
    if on && b.glass && !b.over {
        b.host.shown();
    }
}

impl ExtraBar {
    /// Away until `bars_visible` finds that it shows again.
    pub(super) fn hide(&mut self) {
        self.shown = false;
        show_windows(&self.bar, false);
    }

    /// Its display is gone (or needs no bar any more): the reserved space and the windows go.
    fn destroy(self) {
        crate::system::appbar::remove(self.bar.fg);
        // Before its window goes, if Explorer is quick (else Explorer finds that out itself).
        crate::system::appbar::flush(Duration::from_millis(50));
        self.bar.publish_rect(false);
        let (bg, fg, travel) = (self.bar.bg, self.bar.fg, self.bar.travel_hwnd);
        unsafe {
            let owner = GetWindow(travel, GW_OWNER).unwrap_or_default();
            let _ = DestroyWindow(fg);
            // (The glass lets go of its window first.)
            drop(self.bar);
            let _ = DestroyWindow(bg);
            let _ = DestroyWindow(travel);
            let _ = DestroyWindow(owner);
        }
    }
}

/// The wallpaper's tone under the bars of `mons` (rect, bar height, message id), each display's
/// own picture. On a worker (COM, a decode); answers as `WM_APP_TONE`.
fn spawn_tones(mons: Vec<(RECT, i32, isize)>, notify: HWND) {
    use windows::Win32::System::Com::*;
    /// What was decoded last, by `ToneRequest::key`.
    static DONE: std::sync::Mutex<Vec<(String, f32)>> = std::sync::Mutex::new(Vec::new());
    let target = notify.0 as isize;
    // (RECT is plain data: sent as it is.)
    let _ = std::thread::Builder::new().name("aroot-tones".into()).spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let rects: Vec<RECT> = mons.iter().map(|m| m.0).collect();
        for ((r, h, id), path) in mons.into_iter().zip(crate::ui::desktop::wallpapers(&rects)) {
            let req = icons::ToneRequest::current(path, r.right - r.left, r.bottom - r.top, h);
            let known = DONE.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|d| d.0 == req.key).map(|d| d.1);
            let l = known.unwrap_or_else(|| {
                let l = req.luminance().clamp(0.0, 1.0);
                let mut d = DONE.lock().unwrap_or_else(|e| e.into_inner());
                if d.len() >= crate::ui::bar::MAX_BARS * 2 {
                    d.remove(0);
                }
                d.push((req.key.clone(), l));
                l
            });
            let _ = PostMessageW(Some(HWND(target as *mut _)), icons::WM_APP_TONE, WPARAM((l * 1000.0) as usize), LPARAM(id));
        }
        if com {
            CoUninitialize();
        }
    });
}

impl App {
    // ------------------------------------------------------------ which bars there are

    /// The bars the settings and the displays ask for now.
    fn wanted_bars(&self) -> Vec<(RECT, f32)> {
        if self.cfg.menubar_displays == BarDisplays::Main || self.bar.is_none() {
            return Vec::new();
        }
        let displays = super::dock_visit::other_monitors(RECT::default());
        wanted(self.cfg.menubar_displays, &displays, self.mon, &super::game_mode::stage_game_display)
    }

    /// A display came, went, moved or changed its scale since the bars were laid out.
    pub(super) fn bars_outdated(&self) -> bool {
        let want = self.wanted_bars();
        want.len() != self.bars.len() || want.iter().zip(&self.bars).any(|(w, e)| w.0 != e.mon || (w.1 - e.scale).abs() > 0.01)
    }

    /// Part of `layout` (the main bar's display is known): make, move, lay out or remove the
    /// other displays' bars. Their AppBars are placed by `set_appbar_positions` right after.
    pub(super) fn sync_bars(&mut self) {
        let want = self.wanted_bars();
        if want.is_empty() && self.bars.is_empty() {
            return;
        }
        let have: Vec<RECT> = self.bars.iter().map(|e| e.mon).collect();
        let rects: Vec<RECT> = want.iter().map(|w| w.0).collect();
        // What hangs under a bar that moves goes first.
        if have != rects && self.open_bar() != 0 {
            self.close_menu(false);
            self.menu.hide_now();
            self.close_panel(false);
        }
        let used = self.active_bar.and_then(|k| if k == 0 { None } else { have.get(k - 1).copied() });
        let mut old: Vec<Option<ExtraBar>> = std::mem::take(&mut self.bars).into_iter().map(Some).collect();
        let mut bars: Vec<ExtraBar> = Vec::new();
        let mut register = Vec::new();
        for (&(mon, scale), from) in want.iter().zip(assign(&have, &rects)) {
            let e = match from.and_then(|i| old[i].take()) {
                Some(mut e) => {
                    if e.mon != mon {
                        // Free the old display's edge before another bar takes it.
                        crate::system::appbar::remove(e.bar.fg);
                        register.push(e.bar.fg);
                        e.full = None;
                        e.bar.front = 0;
                        e.fill = FillState::default();
                        e.fresh = Some(Instant::now());
                    }
                    e.mon = mon;
                    e.scale = scale;
                    e
                }
                None => {
                    let mut bar = match unsafe { new_bar(&self.gfx, self._backdrop.as_ref(), self.pal.dark) } {
                        Ok(b) => b,
                        Err(e) => {
                            log(&format!("menu bar on another display: {e}"));
                            continue;
                        }
                    };
                    bar.slot = (1..crate::ui::bar::MAX_BARS).find(|s| !bars.iter().any(|e| e.bar.slot == *s) && !old.iter().flatten().any(|e| e.bar.slot == *s)).unwrap_or(crate::ui::bar::MAX_BARS);
                    // Until its own tone is in.
                    bar.light_text = self.bar.as_ref().is_none_or(|b| b.light_text);
                    register.push(bar.fg);
                    ExtraBar { bar, mon, scale, fill: FillState::default(), full: None, shown: false, fresh: Some(Instant::now()) }
                }
            };
            bars.push(e);
        }
        for e in old.into_iter().flatten() {
            e.destroy();
        }
        if crate::util::debug() {
            log(&format!("menu bars: main on {:?}, others on {:?}", self.mon, want));
        }
        for e in &mut bars {
            let b = &mut e.bar;
            b.glass = self.cfg.menubar_glass;
            b.configure(&self.gfx, e.mon, e.scale, self.cfg.menubar_height, &self.cfg.logo_image);
            if let Some(m) = &self.bar {
                b.share_from(m);
            }
            b.stale = true;
            b.host.invalidate();
            b.host.place(b.x, b.y, b.w, b.h, 0.0, true);
        }
        self.bars = bars;
        if !self.ui_hidden {
            for fg in &register {
                crate::system::appbar::register(*fg, WM_APP_APPBAR);
            }
        }
        if !register.is_empty() {
            // Apps in full screen there, once their work areas are cut.
            self.one_shot(TIMER_GAME1, SETTLE.as_millis() as u32 + 100);
        }
        crate::system::tray::set_icon_px(self.tray_px());
        // The display in use is still the one it was (while one of our own windows is in front),
        // and every bar is named after an app on the display it is on now.
        self.active_bar = used.and_then(|u| self.bars.iter().position(|e| e.mon == u)).map_or(Some(0), |i| Some(i + 1));
        self.bars_active();
        self.update_app_name();
        self.bars_visible();
    }

    /// `menubar_displays` changed in System Settings.
    pub(super) fn bar_displays_changed(&mut self) {
        self.layout_all();
        self.show_all(!self.game_mode);
        self.update_wallpaper_tone();
        self.retarget_location_hook();
        self.render_all();
    }

    /// Tray icons are copied once, at the size of the bar with the largest scale.
    pub(super) fn tray_px(&self) -> i32 {
        let s = self.bars.iter().fold(self.scale, |s, e| s.max(e.scale));
        (16.0 * s).round() as i32
    }

    /// Screen y where the widgets' area starts on display `mon`: under its bar, if it has one.
    pub(super) fn under_bar(&self, mon: &RECT) -> i32 {
        self.bars.iter().find(|e| e.mon == *mon).map_or(mon.top, |e| e.bar.y + e.bar.h)
    }

    // ------------------------------------------------------------ one bar at a time

    /// Run `f` with bar `k` (0 = the main one) as `self.bar`, its display as `self.mon` and
    /// `self.scale`, its colours as `self.fill`. For one synchronous piece of work: no layout
    /// in there.
    pub(super) fn with_bar<R>(&mut self, k: usize, f: impl FnOnce(&mut App) -> R) -> R {
        let k = if k <= self.bars.len() { k } else { 0 };
        let was = self.bar_at;
        self.bar_swap(was.unwrap_or(0));
        self.bar_swap(k);
        self.bar_at = Some(k);
        let r = f(self);
        self.bar_swap(k);
        self.bar_swap(was.unwrap_or(0));
        self.bar_at = was;
        r
    }

    fn bar_swap(&mut self, k: usize) {
        let Some(e) = k.checked_sub(1).and_then(|i| self.bars.get_mut(i)) else { return };
        let Some(bar) = &mut self.bar else { return };
        std::mem::swap(bar, &mut e.bar);
        std::mem::swap(&mut self.mon, &mut e.mon);
        std::mem::swap(&mut self.scale, &mut e.scale);
        std::mem::swap(&mut self.fill, &mut e.fill);
        // The same for every bar: what the bar that was in place has goes along.
        bar.share_from(&e.bar);
        self.fill.skip = e.fill.skip;
        self.fill.move_end = e.fill.move_end;
    }

    /// The main bar's display and scale, also inside `with_bar`.
    pub(super) fn home_space(&self) -> (RECT, f32) {
        match self.bar_at.unwrap_or(0).checked_sub(1).and_then(|i| self.bars.get(i)) {
            Some(e) => (e.mon, e.scale),
            None => (self.mon, self.scale),
        }
    }

    /// The display of bar `k`, also inside `with_bar`.
    fn bar_mon(&self, k: usize) -> Option<RECT> {
        match place_of(k, self.bar_at.unwrap_or(0)) {
            Some(i) => self.bars.get(i).map(|e| e.mon),
            None => Some(self.mon),
        }
    }

    /// Bar `k`, wherever it is right now.
    fn nth_bar(&mut self, k: usize) -> Option<&mut Bar> {
        match place_of(k, self.bar_at.unwrap_or(0)) {
            Some(i) => self.bars.get_mut(i).map(|e| &mut e.bar),
            None => self.bar.as_mut(),
        }
    }

    pub(super) fn each_bar(&mut self, f: impl FnMut(&mut Bar)) {
        self.bar.iter_mut().chain(self.bars.iter_mut().map(|e| &mut e.bar)).for_each(f);
    }

    /// The bar a window message is for.
    pub(super) fn bar_of(&self, fg: HWND) -> usize {
        self.bars.iter().position(|e| e.bar.fg == fg).map_or(0, |i| i + 1)
    }

    /// The bar whose menu or panel is open (its item is highlighted); the main one without any.
    pub(super) fn open_bar(&mut self) -> usize {
        (0..=self.bars.len()).find(|&k| self.nth_bar(k).is_some_and(|b| b.active.is_some())).unwrap_or(0)
    }

    /// The bar on the display window `h` is on, if it shows; else the main one.
    pub(super) fn bar_under(&self, h: HWND) -> usize {
        self.bars.iter().position(|e| e.shown && on_monitor(h, &e.mon)).map_or(0, |i| i + 1)
    }

    /// The bar on the display the pointer is on, if it shows; else the main one.
    pub(super) fn bar_here(&self) -> usize {
        if self.bars.is_empty() {
            return 0;
        }
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let at = self.space_at((p.x, p.y)).0;
        self.bars.iter().position(|e| e.shown && e.mon == at).map_or(0, |i| i + 1)
    }

    /// The bar Ctrl+Alt+F2 and the panel shortcuts open on.
    pub(super) fn key_bar(&self) -> Option<usize> {
        self.bar.as_ref()?;
        let shown: Vec<bool> = std::iter::once(self.main_bar_up()).chain(self.bars.iter().map(|e| e.shown)).collect();
        key_bar(if self.bars.is_empty() { Some(0) } else { self.active_bar }, &shown)
    }

    // ------------------------------------------------------------ menus and panels

    /// Item `seg` of this bar opens its menu or panel: no other bar has one open any more.
    pub(super) fn bar_opens(&mut self, seg: Seg) {
        self.tip_clicked();
        self.each_bar(|b| b.stale |= b.active.take().is_some());
        if let Some(b) = &mut self.bar {
            b.active = Some(seg);
            b.pressed = None;
        }
        self.bars_dim();
    }

    /// The menu or panel under the bar closed.
    pub(super) fn bar_closes(&mut self) {
        self.over_left();
        self.each_bar(|b| b.stale |= b.active.take().is_some());
        self.bars_dim();
    }

    /// An app menu of a dimmed bar is opening: its display comes into use, and the app in front
    /// there is the one the menus are for (it gets the focus when the menu closes).
    pub(super) fn claim_bar(&mut self, seg: Seg) {
        let k = self.bar_at.unwrap_or(0);
        if self.bars.is_empty() || self.active_bar == Some(k) || !matches!(seg, Seg::Logo | Seg::App | Seg::Menu(_)) {
            return;
        }
        let front = HWND(self.bar.as_ref().map_or(0, |b| b.front) as *mut _);
        if front.is_invalid() || unsafe { !IsWindow(Some(front)).as_bool() } {
            return;
        }
        self.last_fg = front;
        self.update_menu_source();
        self.active_bar = Some(k);
    }

    // ------------------------------------------------------------ the display in use

    /// The bar of the display the window in front is on (Some(None): that display has none).
    /// None: one of ours is in front, or nothing.
    fn front_bar(&self) -> Option<Option<usize>> {
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) {
            return None;
        }
        let r = monitor_rect(front_monitor(fg))?;
        let mut mons = (0..=self.bars.len()).filter_map(|k| self.bar_mon(k));
        let home = mons.next()?;
        Some(bar_on(&r, &home, &mons.collect::<Vec<_>>()))
    }

    /// Which display is in use, from the window in front (one of ours changes nothing).
    fn bars_active(&mut self) {
        if !self.bars.is_empty() {
            if let Some(b) = self.front_bar() {
                self.active_bar = b;
            }
        }
        if self.bars_dim() && self.ui_up() {
            self.render_bar();
        }
    }

    /// Dim the bars of the displays not in use. true = one changed.
    fn bars_dim(&mut self) -> bool {
        let alone = self.bars.is_empty();
        let active = self.active_bar;
        let mut changed = false;
        for k in 0..=self.bars.len() {
            let Some(b) = self.nth_bar(k) else { continue };
            changed |= b.set_dim(!alone && dims(k, active, b.active.is_some()));
        }
        changed
    }

    /// `update_app_name` with several bars: the window in front (`fg`) names the bar of its
    /// display; the others keep their own app while it is still there. true = a bar changed.
    pub(super) fn name_fronts(&mut self, fg: HWND) -> bool {
        // (Leaving game mode names the bars before anything else looked at the front window.)
        if let Some(b) = self.front_bar() {
            self.active_bar = b;
        }
        let dimmed = self.bars_dim();
        let here = match self.active_bar {
            Some(k) => self.with_bar(k, |a| {
                let was = std::mem::take(&mut a.last_fg);
                let changed = a.name_front(fg);
                if a.last_fg.is_invalid() {
                    // (Nothing to name a bar after: one of ours, a flyout.)
                    a.last_fg = was;
                } else if let Some(b) = &mut a.bar {
                    b.front = a.last_fg.0 as isize;
                }
                changed
            }),
            None => {
                // In use: a display without a bar (a game's). The commands follow it, no bar does.
                let kept = self.bar.as_ref().map(|b| (b.app_name.clone(), b.titles.clone()));
                self.name_front(fg);
                if let (Some(b), Some((name, titles))) = (&mut self.bar, kept) {
                    (b.app_name, b.titles) = (name, titles);
                }
                false
            }
        };
        here | dimmed | self.name_idle_bars()
    }

    /// The bars of the displays not in use: the app each was named after may be closed,
    /// minimized or moved away; then the topmost window there, or the desktop. true = changed.
    pub(super) fn name_idle_bars(&mut self) -> bool {
        if self.bars.is_empty() || self.game_mode {
            return false;
        }
        let on = |h: HWND, mon: &RECT| unsafe { IsWindow(Some(h)).as_bool() && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h) && on_monitor(h, mon);
        let mut wins: Option<Vec<HWND>> = None;
        let mut changed = false;
        for k in 0..=self.bars.len() {
            if self.active_bar == Some(k) {
                continue;
            }
            let Some(mon) = self.bar_mon(k) else { continue };
            let front = self.nth_bar(k).map_or(0, |b| b.front);
            let h = HWND(front as *mut _);
            if front != 0 && (sysinfo::is_shell_window(h) || on(h, &mon)) {
                continue;
            }
            let next = wins.get_or_insert_with(sysinfo::enum_app_windows).iter().copied().find(|&h| on(h, &mon) && !self.is_own(h));
            changed |= self.with_bar(k, |a| a.name_idle(next));
        }
        changed
    }

    /// Name this bar after `h` (None: the desktop). The front app and its menus stay as they are.
    fn name_idle(&mut self, h: Option<HWND>) -> bool {
        let (was, src) = (self.last_fg, self.amenu.src);
        let changed = match h {
            Some(h) => {
                let c = self.name_front(h);
                if let Some(b) = &mut self.bar {
                    b.front = h.0 as isize;
                }
                c
            }
            None => {
                self.last_fg = unsafe { GetShellWindow() };
                let titles = self.update_menu_source();
                let front = self.last_fg.0 as isize;
                self.bar.as_mut().is_some_and(|b| {
                    b.front = front;
                    let c = titles || b.app_name != "File Explorer";
                    b.app_name = "File Explorer".into();
                    c
                })
            }
        };
        (self.last_fg, self.amenu.src) = (was, src);
        changed
    }

    /// The window in front moved: to another display without a drag (Win+Shift+arrow)?
    pub(super) fn bars_follow(&mut self) {
        if !self.bars.is_empty() && !moving() && self.front_bar().is_some_and(|b| b != self.active_bar) {
            self.bars_moved();
        }
    }

    /// The window in front was dropped somewhere: maybe on another display.
    pub(super) fn bars_moved(&mut self) {
        if self.bars.is_empty() || self.game_mode {
            return;
        }
        self.bars_active();
        if self.update_app_name() {
            self.render_bar();
        }
    }

    // ------------------------------------------------------------ full screen, covers, hiding

    /// Aroot's windows are up (not before the start is done, in game mode or with the UI hidden).
    fn ui_up(&self) -> bool {
        !self.game_mode && !self.ui_hidden && unsafe { IsWindowVisible(self.dock.fg).as_bool() }
    }

    /// An extra bar is on screen.
    pub(super) fn extras_show(&self) -> bool {
        !self.game_mode && !self.ui_hidden && !self.cleaned_up && self.bars.iter().any(|e| e.shown)
    }

    /// End of a game mode evaluation: an app in full screen on another display takes that
    /// display's bar away, and only that one.
    pub(super) fn bars_fullscreen(&mut self) {
        if self.bars.is_empty() || self.game_mode {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        let front = (!fg.is_invalid() && !self.is_own(fg)).then(|| monitor_rect(front_monitor(fg))).flatten();
        let shell = front.is_some() && sysinfo::is_shell_window(fg);
        for i in 0..self.bars.len() {
            let mon = self.bars[i].mon;
            match self.bars[i].fresh {
                Some(t) if t.elapsed() < SETTLE => continue,
                Some(_) => {
                    // A new bar: something on its display may be in full screen already.
                    self.bars[i].fresh = None;
                    let top = sysinfo::enum_app_windows().into_iter().find(|&h| on_monitor(h, &mon) && unsafe { !IsIconic(h).as_bool() } && !sysinfo::is_cloaked(h) && !self.is_own(h));
                    self.bars[i].full = top.filter(|&h| fullscreen::window_fills(h, &mon)).map(|h| h.0 as isize);
                }
                None => {}
            }
            let holds = self.bars[i].full.filter(|&h| {
                let h = HWND(h as *mut _);
                fullscreen::still_fills(h, &mon) && on_monitor(h, &mon)
            });
            let here = (front == Some(mon)).then(|| (fg.0 as isize, !shell && fullscreen::window_fills(fg, &mon)));
            let full = full_next(holds, here).or_else(|| self.over_holds(&mon, fg));
            self.over_changed(&mon, full);
            self.bars[i].full = full;
        }
        self.bars_visible();
        self.bars_active();
    }

    /// The front app moved or changed size: did it go into or out of full screen on a display
    /// with a bar of its own?
    pub(super) fn extra_fullscreen_changed(&self) -> bool {
        if self.bars.is_empty() {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_invalid() || self.is_own(fg) || sysinfo::is_shell_window(fg) {
            return false;
        }
        self.bars.iter().any(|e| {
            let here = on_monitor(fg, &e.mon) && fullscreen::window_fills(fg, &e.mon);
            here != (e.full == Some(fg.0 as isize))
        })
    }

    /// Which extra bars show has changed (full screen, a display's black cover): apply it.
    pub(super) fn bars_visible(&mut self) {
        let mut changed = false;
        for i in 0..self.bars.len() {
            let e = &self.bars[i];
            let on = shows(e.full.is_some(), self.is_over(&e.mon), self.screens.iter().any(|s| s.mon == e.mon && s.is_off()));
            if on == e.shown {
                continue;
            }
            changed = true;
            self.bars[i].shown = on;
            if !on {
                self.hide_tip();
            }
            if !on && self.bars[i].bar.active.is_some() {
                self.close_menu(false);
                self.close_panel(false);
            }
            // (Otherwise `show_all` shows them with the rest.)
            if self.ui_up() {
                show_windows(&self.bars[i].bar, on);
                if on {
                    self.with_bar(i + 1, |a| {
                        a.fill.sig.clear();
                        a.bar_fill(true);
                        a.render_bar();
                    });
                }
            }
        }
        if changed {
            self.status_link();
        }
    }

    /// Part of `show_all`.
    pub(super) fn show_extras(&self, show: bool) {
        for e in &self.bars {
            show_windows(&e.bar, show && e.shown);
        }
    }

    // ------------------------------------------------------------ drawing

    /// The rest of `render_bar`: the bars not in place. Outside `with_bar` all of them, inside it
    /// only those with something new (a status item changed, a menu closed on another bar).
    pub(super) fn render_others(&mut self) {
        let Some(cur) = &self.bar else { return };
        let mut moving = false;
        for e in &mut self.bars {
            e.bar.share_from(cur);
            if self.bar_at.is_some() && !e.bar.stale {
                continue;
            }
            // Hidden: drawn when it comes back. (The main bar waiting in this place always is.)
            if !e.shown && e.bar.slot != 0 {
                e.bar.stale = true;
                continue;
            }
            e.bar.render(&self.gfx, &self.pal);
            moving |= e.bar.animating();
        }
        if moving {
            self.start_anim();
        }
    }

    /// One animation step of every bar, each drawn on its own. true = one still moves; `on` gets
    /// the displays where one does.
    pub(super) fn tick_bars(&mut self, on: &mut Vec<RECT>) -> bool {
        let mut moving = false;
        for k in 0..=self.bars.len() {
            if k > 0 && !self.bars[k - 1].shown {
                continue;
            }
            let mon = if k == 0 { self.home_space().0 } else { self.bars[k - 1].mon };
            // (While a faster display sets the pace it draws as often as its own refresh.)
            let due = !self.nth_bar(k).is_some_and(|b| b.animating()) || crate::ui::motion::due(&mon);
            if !due || self.nth_bar(k).is_some_and(|b| b.tick()) {
                moving = true;
                on.push(mon);
                if due {
                    self.with_bar(k, |a| a.render_bar());
                }
            }
        }
        // A bar over an app in full screen that is out of sight now.
        self.over_arrived();
        moving
    }

    /// The unibody pass of every bar that shows (`unibody.rs`).
    pub(super) fn fill_bars(&mut self, sample: bool) {
        for k in 0..=self.bars.len() {
            if k == 0 || self.bars[k - 1].shown {
                self.with_bar(k, |a| a.bar_fill(sample));
            }
        }
    }

    /// The next unibody pass starts from nothing on every bar.
    pub(super) fn forget_fills(&mut self) {
        self.fill.sig.clear();
        self.bars.iter_mut().for_each(|e| e.fill.sig.clear());
    }

    /// Part of `update_wallpaper_tone`: every other display's own wallpaper.
    pub(super) fn extra_tones(&mut self) {
        let mut ask = Vec::new();
        for e in &mut self.bars {
            // (Counted up with a glass bar too: a late answer is dropped.)
            e.bar.tone_gen += 1;
            if e.bar.glass {
                e.bar.light_text = e.bar.host.is_dark();
            } else {
                ask.push((e.mon, e.bar.h, tone_id(e.bar.slot, e.bar.tone_gen)));
            }
        }
        if !ask.is_empty() {
            spawn_tones(ask, self.dock.fg);
        }
    }

    /// `WM_APP_TONE`: the wallpaper's luminance for one bar.
    pub(super) fn tone_answer(&mut self, luminance: f32, id: isize) {
        let (slot, gen) = tone_slot(id);
        let k = if slot == 0 { Some(0) } else { self.bars.iter().position(|e| e.bar.slot == slot).map(|i| i + 1) };
        let Some(k) = k else { return };
        let changed = self.nth_bar(k).is_some_and(|b| {
            let light = crate::ui::bar::light_text_for(luminance, Some(b.light_text));
            !b.glass && gen == b.tone_gen && std::mem::replace(&mut b.light_text, light) != light
        });
        if changed {
            self.with_bar(k, |a| a.render_bar());
        }
    }

    /// The glass of one bar turned light or dark (`glass_glue.rs`).
    pub(super) fn bar_glass_tone(&mut self, host: HWND) {
        for k in 0..=self.bars.len() {
            let changed = self.nth_bar(k).is_some_and(|b| {
                let light = b.host.is_dark();
                b.host.hwnd == host && b.glass && std::mem::replace(&mut b.light_text, light) != light
            });
            if changed {
                self.with_bar(k, |a| a.render_bar());
            }
        }
    }
}

/// `--bar-render <dir>`: the bars of a 1920x1080 display at 100 % (main) beside a 2560x1600 one at
/// 200 %, as the decisions above make them, with each display in use in turn (no window).
#[cfg(aroot_dev)]
pub fn render_displays(dir: &std::path::Path) {
    let all = [(RECT { left: 0, top: 0, right: 1920, bottom: 1080 }, 1.0), (RECT { left: 1920, top: -297, right: 4480, bottom: 1303 }, 2.0)];
    let home = all[0].0;
    let extras = wanted(BarDisplays::All, &all, home, &|_| false);
    let rects: Vec<RECT> = extras.iter().map(|e| e.0).collect();
    for (name, used) in [("main-in-use", all[0].0), ("other-in-use", all[1].0)] {
        let active = bar_on(&used, &home, &rects);
        let bars: Vec<_> = std::iter::once(&all[0])
            .chain(&extras)
            .enumerate()
            .map(|(k, (r, s))| (r.right - r.left, r.bottom - r.top, *s, dims(k, active, false), ["Visual Studio Code", "Google Chrome"][k.min(1)]))
            .collect();
        let d = dir.join(name);
        let _ = std::fs::create_dir_all(&d);
        crate::ui::bar::render_displays(&d, &bars);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn r(l: i32, t: i32, rt: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: rt, bottom: b }
    }

    /// A 1080p primary at 100 % with a 2560x1600 laptop panel at 200 % to its right, a bit higher.
    const DESK: (RECT, f32) = (r(0, 0, 1920, 1080), 1.0);
    const LAPTOP: (RECT, f32) = (r(1920, -297, 4480, 1303), 2.0);
    const THIRD: (RECT, f32) = (r(-2560, 0, 0, 1440), 1.5);

    #[test]
    fn every_bar_is_found_while_another_is_in_place() {
        // Bars 0 (main), 1, 2; `with_bar(at)` swaps bar `at` with the main one.
        for at in 0..3usize {
            let (mut here, mut rest) = (0, vec![1, 2]);
            if at > 0 {
                std::mem::swap(&mut here, &mut rest[at - 1]);
            }
            for k in 0..3 {
                assert_eq!(place_of(k, at).map_or(here, |i| rest[i]), k, "bar {k} while {at} is in place");
            }
        }
    }

    fn free(_: &RECT) -> bool {
        false
    }

    #[test]
    fn main_only_is_the_default_and_makes_no_other_bar() {
        assert_eq!(crate::config::Config::default().menubar_displays, BarDisplays::Main);
        assert!(wanted(BarDisplays::Main, &[DESK, LAPTOP], DESK.0, &free).is_empty());
    }

    #[test]
    fn every_other_display_gets_a_bar_at_its_own_scale() {
        assert_eq!(wanted(BarDisplays::All, &[DESK, LAPTOP], DESK.0, &free), vec![LAPTOP]);
        assert_eq!(wanted(BarDisplays::All, &[LAPTOP, DESK, THIRD], DESK.0, &free), vec![THIRD, LAPTOP], "left to right");
        // The laptop alone (unplugged), and the laptop as the primary.
        let alone = (r(0, 0, 2560, 1600), 2.0);
        assert!(wanted(BarDisplays::All, &[alone], alone.0, &free).is_empty());
        assert_eq!(wanted(BarDisplays::All, &[DESK, LAPTOP], LAPTOP.0, &free), vec![DESK]);
        // Mirrored displays share one rect; a display without a size isn't one.
        assert_eq!(wanted(BarDisplays::All, &[DESK, LAPTOP, LAPTOP, (r(5, 5, 5, 5), 1.0)], DESK.0, &free), vec![LAPTOP]);
        let many: Vec<_> = (0..12).map(|i| (r(i * 100, 0, i * 100 + 100, 100), 1.0)).collect();
        assert_eq!(wanted(BarDisplays::All, &many, many[0].0, &free).len(), crate::ui::bar::MAX_BARS - 1);
    }

    #[test]
    fn nothing_on_a_games_display() {
        // A game on the primary: the main bar moves to the laptop (ADR-026), no bar stays behind.
        assert!(wanted(BarDisplays::All, &[DESK, LAPTOP], LAPTOP.0, &|m| *m == DESK.0).is_empty());
        // A game on the laptop: the main bar stays, the laptop's goes.
        assert!(wanted(BarDisplays::All, &[DESK, LAPTOP], DESK.0, &|m| *m == LAPTOP.0).is_empty());
        // With a third display its bar stays.
        assert_eq!(wanted(BarDisplays::All, &[DESK, LAPTOP, THIRD], LAPTOP.0, &|m| *m == DESK.0), vec![THIRD]);
    }

    #[test]
    fn bars_stay_where_they_are_and_spare_ones_are_reused() {
        let (a, b, c) = (DESK.0, LAPTOP.0, THIRD.0);
        assert_eq!(assign(&[], &[b]), vec![None], "plugged in");
        assert_eq!(assign(&[b], &[]), Vec::<Option<usize>>::new(), "unplugged");
        assert_eq!(assign(&[c, b], &[b]), vec![Some(1)]);
        assert_eq!(assign(&[b], &[c, b]), vec![None, Some(0)]);
        // Another resolution, or the other display became the primary: the same windows move.
        assert_eq!(assign(&[b], &[r(1920, 0, 3840, 1200)]), vec![Some(0)]);
        assert_eq!(assign(&[b], &[a]), vec![Some(0)]);
        assert_eq!(assign(&[c, b], &[a, b]), vec![Some(0), Some(1)]);
    }

    #[test]
    fn an_app_in_full_screen_takes_only_its_own_displays_bar() {
        // In front and filling this display.
        assert_eq!(full_next(None, Some((7, true))), Some(7));
        // Work goes on elsewhere, or a menu of ours is in front: it stays in full screen.
        assert_eq!(full_next(Some(7), None), Some(7));
        // Another window in front here, or it stopped filling the display.
        assert_eq!(full_next(Some(7), Some((8, false))), None);
        assert_eq!(full_next(None, None), None);
        assert!(shows(false, false, false));
        assert!(!shows(true, false, false), "full screen");
        assert!(shows(true, true, false), "called from the top edge");
        assert!(!shows(false, false, true) && !shows(true, true, true), "the display is off");
    }

    #[test]
    fn the_display_in_use_has_the_bright_bar() {
        let extras = [LAPTOP.0];
        assert_eq!(bar_on(&DESK.0, &DESK.0, &extras), Some(0));
        assert_eq!(bar_on(&LAPTOP.0, &DESK.0, &extras), Some(1));
        assert_eq!(bar_on(&THIRD.0, &DESK.0, &extras), None, "a game's display");
        assert!(!dims(1, Some(1), false) && dims(0, Some(1), false));
        assert!(!dims(0, Some(1), true), "a panel hangs under it");
        assert!(dims(0, None, false) && dims(1, None, false));
    }

    #[test]
    fn the_keyboard_opens_the_bar_of_the_display_in_use() {
        assert_eq!(key_bar(Some(1), &[true, true]), Some(1));
        assert_eq!(key_bar(Some(0), &[true, true]), Some(0));
        assert_eq!(key_bar(Some(1), &[true, false]), None, "an app in full screen there, as with one bar");
        assert_eq!(key_bar(None, &[false, true]), Some(1));
        assert_eq!(key_bar(Some(0), &[true]), Some(0));
        assert_eq!(key_bar(Some(0), &[false]), None);
    }

    #[test]
    fn tone_answers_find_their_bar() {
        assert_eq!(tone_id(0, 5), 5, "the main bar's is the plain generation");
        for (slot, gen) in [(0, 1), (1, 1), (7, 123_456)] {
            assert_eq!(tone_slot(tone_id(slot, gen)), (slot, gen));
        }
    }
}
