//! Notifications (vault: Shell Mode › Notifications): macOS-style banners at the top right
//! under the menu bar, and the list the Notification Center panel shows.
//!
//! What arrives here: Aroot's own events (a date from the vault that is today, a script's
//! `aroot --notify`), tray balloons (`NIF_INFO`, received by the tray host) when Aroot takes
//! them (shell mode, where Explorer shows none, or "Show tray notifications as banners"), and
//! every app's toasts while the notification takeover is on (`system::toasts`).
//! Every notification goes into the list at once; a banner is only a view of it.
//!
//! Banners (`banner.rs`): our own glass windows, never activated, topmost. They slide in from
//! the right (Reduce Motion: fade), stack newest on top (at most three), leave after
//! `SHOW_MS` unless the pointer rests on them, go with a swipe to the right (kept in the list)
//! or with their close button (cleared). A click opens what the notification is about. Resting
//! the pointer on one opens a row of actions: Open, Mute 1 Hour (`mute.rs`), Dismiss.
//!
//! Safety (vault: Game and Anti-cheat Safety): nothing here polls. A banner's dismiss timer
//! runs only while it is on screen; its frames come from the app's animation loop only while
//! it moves. In game mode no banner is made (the app queues silently) and `hide_all` destroys
//! the ones on screen with their timers. A tray app is messaged only after the user clicked
//! or closed its notification (`tray::balloon_event`).

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::backdrop::Backdrop;
use crate::ui::gfx::*;
use crate::ui::icons::Pixels;
use crate::ui::textsize;

mod banner;
mod mute;
#[cfg(aroot_dev)]
mod shots;

#[cfg(aroot_dev)]
pub use shots::render_png;
pub(crate) use banner::draw_close;
pub use mute::MuteView;

/// Posted to the app's control window: wParam = `NOTIFY_*`, lParam = a notification id.
pub const WM_APP_NOTIFY: u32 = WM_APP + 152;
/// A banner started moving: the app runs frames (`frame`).
pub const NOTIFY_ANIM: usize = 1;
/// A banner was clicked: open what it is about (lParam = id).
pub const NOTIFY_OPEN: usize = 2;
/// A banner's close button: cleared by the user (lParam = id).
pub const NOTIFY_CLOSE: usize = 3;
/// A banner's "Mute 1 Hour" (lParam = id).
pub const NOTIFY_MUTE: usize = 4;

/// Notifications kept for the Notification Center (today's; the oldest goes first).
pub const MAX_NOTES: usize = 64;
/// Banners on screen at once (a fourth pushes the oldest out; it stays in the list).
pub const MAX_BANNERS: usize = 3;
/// How long a banner stays (ms) and, after the pointer left it, how long it lingers.
pub const SHOW_MS: u32 = 5000;
pub const LINGER_MS: u32 = 3000;

/// What a notification shows on its left: the app's icon, or one of Aroot's glyph tiles.
#[derive(Clone)]
pub enum Icon {
    Image(Arc<Pixels>),
    /// A Segoe Fluent glyph on a rounded tile of this colour (Aroot's own notifications).
    Glyph(char, (f32, f32, f32)),
}

/// Calendar (Segoe Fluent) and a bell.
pub const G_CALENDAR: char = '\u{E787}';
pub const G_BELL: char = '\u{EA8F}';
/// The tiles' colours: Calendar red, Aroot blue.
pub const RED: (f32, f32, f32) = (0.96, 0.27, 0.24);
pub const BLUE: (f32, f32, f32) = (0.04, 0.52, 1.0);

/// Where a notification came from (and so what a click does).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    /// One of Aroot's own; `Act` says what opening it does.
    Aroot(Act),
    /// A tray app's balloon (the tray host's icon id).
    Tray(u64),
    /// Another app's toast, read by the notification takeover (its `UserNotification` id).
    Toast(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    None,
    /// Open the vault note with the dates.
    OpenDates,
}

#[derive(Clone)]
pub struct Note {
    pub id: u64,
    /// Group key in the Notification Center ("aroot", an exe name, "script:<name>").
    pub group: String,
    pub app: String,
    pub title: String,
    pub body: String,
    pub icon: Icon,
    pub origin: Origin,
    pub at: Instant,
    /// Local time it came in (hour, minute) and the day (days since 1970).
    pub clock: (u32, u32),
    pub day: i64,
}

impl Note {
    /// A click has something to open (a script's note is only text).
    fn opens(&self) -> bool {
        self.origin != Origin::Aroot(Act::None)
    }
}

/// A notification to add.
pub struct New {
    pub group: String,
    pub app: String,
    pub title: String,
    pub body: String,
    pub icon: Icon,
    pub origin: Origin,
}

/// Where the banner stack hangs: its right edge, its top (under the menu bar) and the scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub right: i32,
    pub top: i32,
    pub s: f32,
}

/// What the Notification Center panel lists: one group per app, newest first.
#[derive(Clone)]
pub struct Group {
    pub key: String,
    pub app: String,
    pub icon: Icon,
    /// All of them, newest first (the panel stacks them).
    pub notes: Vec<NoteView>,
    /// No banners for now (`mute.rs`).
    pub muted: bool,
}

#[derive(Clone)]
pub struct NoteView {
    pub id: u64,
    pub title: String,
    pub body: String,
    pub when: String,
    pub icon: Icon,
    /// A click has something to open.
    pub opens: bool,
}

/// What the panel or the app asks of the list.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Open the Notification Center (the Calendar panel's "Notifications…" row).
    Center,
    /// Windows' own notification center (companion mode: the toasts live there).
    Windows,
    ClearAll,
    ClearGroup(String),
    /// Open a notification (and take it out of the list).
    Open(u64),
    /// Clear one notification (a card's close button).
    Dismiss(u64),
    /// No banners from this app for an hour (group key, app name); its notifications are still listed.
    Mute(String, String),
    Unmute(String),
}

struct State {
    notes: Vec<Note>,
    mutes: Vec<mute::Mute>,
    next: u64,
    banners: Vec<banner::Banner>,
    place: Place,
    pal: Palette,
    gfx: Option<Gfx>,
    clock: crate::ui::motion::Clock,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Shell mode (no Explorer): Aroot takes the tray balloons. Seam for the shell-mode core:
/// `set_shell_mode(crate::shell::is_shell())` once at start replaces the guess below.
static SHELL_MODE: AtomicBool = AtomicBool::new(false);
static SHELL_MODE_SET: AtomicBool = AtomicBool::new(false);

/// Tell the notifications which mode Aroot runs in (see `SHELL_MODE`); the shell-mode core
/// calls it once at start with `crate::shell::is_shell()`.
pub fn set_shell_mode(on: bool) {
    SHELL_MODE.store(on, Ordering::Relaxed);
    SHELL_MODE_SET.store(true, Ordering::Relaxed);
}

/// Aroot is the Windows shell. Until the shell-mode core says, a start without a shell window
/// (Explorer not running) counts as shell mode (ADR-022's rule for picking the mode).
pub fn shell_mode() -> bool {
    if !SHELL_MODE_SET.load(Ordering::Relaxed) {
        let none = unsafe { GetShellWindow() }.is_invalid();
        set_shell_mode(none);
    }
    SHELL_MODE.load(Ordering::Relaxed)
}

/// Quitting (`ui::release`): the banners and what they draw with.
pub fn release() {
    drop(STATE.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())));
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|c| match c.try_borrow_mut() {
        Ok(mut s) => {
            if s.is_none() {
                *s = Some(State {
                    notes: Vec::new(),
                    mutes: Vec::new(),
                    next: 1,
                    banners: Vec::new(),
                    place: Place { right: 0, top: 0, s: 1.0 },
                    pal: Palette::new(false, 0.25, crate::config::Accent::Auto),
                    gfx: None,
                    clock: crate::ui::motion::Clock::new(),
                });
            }
            s.as_mut().map(f)
        }
        Err(_) => None,
    })
}

/// Today as days since 1970 and the local time (hour, minute).
fn local_now() -> (i64, (u32, u32)) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (crate::features::today::days_from_civil(t.wYear as i64, t.wMonth as u32, t.wDay as u32), (t.wHour as u32, t.wMinute as u32))
}

/// "now", "5m ago", "2h ago" (macOS), or the time for anything older than half a day.
pub fn when(age_s: u64, clock: (u32, u32)) -> String {
    match age_s {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m ago", age_s / 60),
        3600..=43199 => format!("{}h ago", age_s / 3600),
        _ => format!("{}:{:02}", clock.0, clock.1),
    }
}

// ---------------------------------------------------------------- the app's side

/// Windows' text size for the banners: as far as three of them still fit the display.
fn text_zoom(s: f32, mon: &RECT) -> f32 {
    textsize::zoom(s, textsize::size(mon), (banner::WIDTH + 40.0, 420.0))
}

/// Where the banners hang (call on layout changes and before a banner shows).
pub fn set_place(mut p: Place) {
    // The banners grow with Windows' text size (the place's margins stay the display's).
    let mon = textsize::monitor_at(POINT { x: p.right - 1, y: p.top });
    p.s *= text_zoom(p.s, &mon);
    with(|st| {
        if st.place != p {
            st.place = p;
            st.restack(true);
        }
    });
}

/// Theme, accent or glass changed: the banners on screen are drawn again.
pub fn set_palette(pal: &Palette) {
    with(|st| {
        st.pal = *pal;
        for b in st.banners.iter_mut() {
            b.set_dark(pal.dark);
        }
        st.redraw_all();
    });
}

/// Add a notification to the list (shown as a banner only through `show`). Returns its id.
pub fn add(n: New) -> u64 {
    with(|st| {
        let id = st.next;
        st.next += 1;
        let (day, clock) = local_now();
        st.notes.push(Note { id, group: n.group, app: n.app, title: n.title, body: n.body, icon: n.icon, origin: n.origin, at: Instant::now(), clock, day });
        if st.notes.len() > MAX_NOTES {
            st.notes.remove(0);
        }
        id
    })
    .unwrap_or(0)
}

/// Show note `id` (still in the list) as the newest banner. true = the app must run frames.
pub fn show(id: u64, bd: Option<&Backdrop>) -> bool {
    with(|st| st.show_banner(id, bd)).unwrap_or(false)
}

/// The tray app took its balloon back (or its icon went): out of the list and off screen.
pub fn withdraw_tray(icon: u64) -> bool {
    withdraw(Origin::Tray(icon))
}

/// Every notification from `origin` out of the list and off screen (a tray app took its
/// balloon back, a toast left Windows' notification center). true = frames needed.
pub fn withdraw(origin: Origin) -> bool {
    with(|st| {
        let gone: Vec<u64> = st.notes.iter().filter(|n| n.origin == origin).map(|n| n.id).collect();
        st.notes.retain(|n| n.origin != origin);
        gone.iter().fold(false, |a, id| st.dismiss_banner(*id, true) | a)
    })
    .unwrap_or(false)
}

/// Take a notification out of the list (opened, or cleared with its close button); its banner
/// leaves. Returns it and whether frames are needed.
pub fn take(id: u64) -> (Option<Note>, bool) {
    with(|st| {
        let n = st.notes.iter().position(|n| n.id == id).map(|i| st.notes.remove(i));
        let anim = st.dismiss_banner(id, false);
        (n, anim)
    })
    .unwrap_or((None, false))
}

/// Clear Notification Center (one app's group, or all). Returns what was cleared (tray apps
/// hear `NIN_BALLOONTIMEOUT` for theirs) and whether frames are needed.
pub fn clear(group: Option<&str>) -> (Vec<Note>, bool) {
    with(|st| {
        let (gone, keep): (Vec<Note>, Vec<Note>) = std::mem::take(&mut st.notes).into_iter().partition(|n| group.is_none_or(|g| n.group == g));
        st.notes = keep;
        let anim = gone.iter().fold(false, |a, n| st.dismiss_banner(n.id, false) | a);
        (gone, anim)
    })
    .unwrap_or((Vec::new(), false))
}

/// A new day: yesterday's notifications leave the Notification Center (it lists today's).
pub fn new_day() {
    let (today, _) = local_now();
    with(|st| st.notes.retain(|n| n.day >= today));
}

/// The Notification Center's groups: newest app first, all its notifications, newest first.
pub fn groups() -> Vec<Group> {
    with(|st| {
        let now = mute::unix_now();
        build_groups(&st.notes, Instant::now(), |k| mute::is_on(&st.mutes, k, now))
    })
    .unwrap_or_default()
}

// ---------------------------------------------------------------- muted apps

/// Start: the apps muted before a restart.
pub fn load_mutes() {
    let text = std::fs::read_to_string(mute::file()).unwrap_or_default();
    with(|st| st.mutes = mute::parse(&text, mute::unix_now()));
}

/// The muted apps, for the Notification Center (those whose hour is over are forgotten).
pub fn mutes() -> Vec<MuteView> {
    with(|st| {
        let now = mute::unix_now();
        let n = st.mutes.len();
        st.mutes.retain(|m| mute::live(m, now));
        if st.mutes.len() != n {
            st.save_mutes();
        }
        st.mutes.iter().map(|m| MuteView { key: m.key.clone(), app: m.app.clone(), until: crate::features::timer::clock(m.until * 1000) }).collect()
    })
    .unwrap_or_default()
}

/// No banners from app `key` for an hour; the ones on screen leave. true = frames needed.
pub fn mute(key: &str, app: &str) -> bool {
    with(|st| {
        mute::add(&mut st.mutes, key, app, mute::unix_now());
        st.save_mutes();
        let ids: Vec<u64> = st.notes.iter().filter(|n| n.group == key).map(|n| n.id).collect();
        ids.iter().fold(false, |a, id| st.dismiss_banner(*id, false) | a)
    })
    .unwrap_or(false)
}

pub fn unmute(key: &str) {
    with(|st| {
        st.mutes.retain(|m| m.key != key);
        st.save_mutes();
    });
}

/// The app of notification `id`: its group key and name.
pub fn app_of(id: u64) -> Option<(String, String)> {
    with(|st| st.notes.iter().find(|n| n.id == id).map(|n| (n.group.clone(), n.app.clone()))).flatten()
}

/// Group `notes` by app, newest first (shared with the off-screen renders).
fn build_groups(notes: &[Note], now: Instant, muted: impl Fn(&str) -> bool) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for n in notes.iter().rev() {
        let view = NoteView { id: n.id, title: n.title.clone(), body: n.body.clone(), when: when(now.saturating_duration_since(n.at).as_secs(), n.clock), icon: n.icon.clone(), opens: n.opens() };
        match out.iter_mut().find(|g| g.key == n.group) {
            Some(g) => g.notes.push(view),
            None => out.push(Group { key: n.group.clone(), app: n.app.clone(), icon: n.icon.clone(), notes: vec![view], muted: muted(&n.group) }),
        }
    }
    out
}

/// Notifications in the list.
#[allow(dead_code)] // the bar's clock badge (later)
pub fn count() -> usize {
    with(|st| st.notes.len()).unwrap_or(0)
}

/// The Notification Center opens: it lists what the banners show, so they leave. true = frames
/// needed.
pub fn leave_all() -> bool {
    with(|st| {
        for b in st.banners.iter_mut() {
            b.leave(false);
        }
        !st.banners.is_empty()
    })
    .unwrap_or(false)
}

/// Game mode (or quitting): every banner goes at once, with its timer. The list stays.
pub fn hide_all() {
    with(|st| {
        for b in st.banners.drain(..) {
            b.destroy();
        }
    });
}

/// One animation frame of the banners. false = nothing moves any more.
pub fn frame() -> bool {
    with(|st| {
        if st.banners.is_empty() {
            st.clock.reset();
            return false;
        }
        let dt = st.clock.dt();
        let place = st.place;
        let mut moving = false;
        let mut done = Vec::new();
        // (A banner opening its actions is drawn again; the others only move.)
        let g = if st.banners.iter().any(|b| b.growing()) { st.gfx() } else { None };
        let pal = st.pal;
        for (i, b) in st.banners.iter_mut().enumerate() {
            let (m, gone) = b.step(g.as_ref(), &pal, dt, &place);
            moving |= m;
            if gone {
                done.push(i);
            }
        }
        for i in done.into_iter().rev() {
            st.banners.remove(i).destroy();
            moving = true;
        }
        if !moving {
            st.clock.reset();
        }
        moving
    })
    .unwrap_or(false)
}

/// One of the banner windows (the app treats them as its own, never as a front app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && STATE.with(|c| c.try_borrow().map(|s| s.as_ref().is_some_and(|s| s.banners.iter().any(|b| b.owns(h)))).unwrap_or(false))
}

/// DWM restart / display change: the banners' glass again.
pub fn recover(bd: Option<&Backdrop>) {
    with(|st| {
        for b in st.banners.iter_mut() {
            b.recover(bd);
        }
        st.restack(true);
    });
}

fn post(what: usize, id: u64) {
    unsafe {
        let _ = PostMessageW(Some(crate::app::ctrl_hwnd()), WM_APP_NOTIFY, WPARAM(what), LPARAM(id as isize));
    }
}

impl State {
    fn gfx(&mut self) -> Option<Gfx> {
        if self.gfx.is_none() {
            self.gfx = crate::ui::dialog::shared_gfx().ok();
        }
        self.gfx.as_ref().map(|g| g.handle())
    }

    /// Put note `id` on screen as the newest banner. true = frames needed.
    fn show_banner(&mut self, id: u64, bd: Option<&Backdrop>) -> bool {
        let Some(note) = self.notes.iter().find(|n| n.id == id).cloned() else { return false };
        if mute::is_on(&self.mutes, &note.group, mute::unix_now()) {
            return false;
        }
        let Some(g) = self.gfx() else { return false };
        if self.place.right <= 0 && self.place.top == 0 {
            return false;
        }
        match banner::Banner::new(&g, &self.pal, bd, &note, &self.place) {
            Ok(b) => {
                self.banners.insert(0, b);
                // A fourth pushes the oldest out (it stays in the list).
                let mut shown = 0;
                for b in self.banners.iter_mut() {
                    if !b.leaving() {
                        shown += 1;
                        if shown > MAX_BANNERS {
                            b.leave(false);
                        }
                    }
                }
                self.restack(false);
                true
            }
            Err(e) => {
                crate::util::log(&format!("notification banner: {e}"));
                false
            }
        }
    }

    /// The banner of note `id` leaves (`now` = without its slide). true = frames needed.
    fn dismiss_banner(&mut self, id: u64, now: bool) -> bool {
        let Some(i) = self.banners.iter().position(|b| b.note == id) else { return false };
        if now {
            self.banners.remove(i).destroy();
            self.restack(false);
            return false;
        }
        self.banners[i].leave(false);
        self.restack(false);
        true
    }

    /// Each banner's slot: newest on top, the others below it (`jump` = no slide, a new place).
    fn restack(&mut self, jump: bool) {
        // 6.5 DIP between stacked banners (measured).
        let gap = (6.5 * self.place.s).round() as i32;
        let mut y = self.place.top;
        for b in self.banners.iter_mut() {
            b.slot(y, jump, &self.place);
            if !b.leaving() {
                y += b.slot_h() + gap;
            }
        }
    }

    fn save_mutes(&self) {
        let file = mute::file();
        let r = if self.mutes.is_empty() { std::fs::remove_file(&file) } else { std::fs::write(&file, mute::render(&self.mutes)) };
        if let Err(e) = r.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
            crate::util::log(&format!("notify-muted.txt: {e}"));
        }
    }

    fn redraw_all(&mut self) {
        let Some(g) = self.gfx() else { return };
        let pal = self.pal;
        let notes = self.notes.clone();
        for b in self.banners.iter_mut() {
            if let Some(n) = notes.iter().find(|n| n.id == b.note) {
                b.redraw(&g, &pal, n);
            }
        }
    }
}

// ---------------------------------------------------------------- drawing shared with the panel

/// Notification icons of a surface that repaints often (the Notification Center, every frame
/// of its fades and scrolls): each made once per icon, size and look instead of every frame.
/// The bitmaps belong to that surface's render target.
#[derive(Default)]
pub struct IconCache(RefCell<Vec<CachedIcon>>);

/// Icons `IconCache` keeps although the last frame didn't draw them.
const KEEP_ICONS: usize = 32;

struct CachedIcon {
    /// Held, so the pointer can't be reused by other pixels while the entry lives.
    px: Arc<Pixels>,
    /// (cell px, tile look, on a uniform tile).
    key: (u32, u64, bool),
    /// Drawn since the last `sweep`.
    used: bool,
    bmp: ID2D1Bitmap,
}

impl IconCache {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// After a frame: drop the icons it didn't draw, once there are more than a screenful (a
    /// scrolled list needs them again in a moment). A frame that drew none, such as one showing
    /// a bitmap of the content, keeps them all.
    pub fn sweep(&self) {
        let mut v = self.0.borrow_mut();
        if v.len() <= KEEP_ICONS || !v.iter().any(|c| c.used) {
            v.iter_mut().for_each(|c| c.used = false);
            return;
        }
        v.retain(|c| c.used);
        for c in v.iter_mut() {
            c.used = false;
        }
    }

    fn get(&self, px: &Arc<Pixels>, key: (u32, u64, bool), make: impl FnOnce() -> Option<ID2D1Bitmap>) -> Option<ID2D1Bitmap> {
        let mut v = self.0.borrow_mut();
        if let Some(c) = v.iter_mut().find(|c| Arc::ptr_eq(&c.px, px) && c.key == key) {
            c.used = true;
            return Some(c.bmp.clone());
        }
        // (A failed bake isn't kept: the next frame tries again.)
        let bmp = make()?;
        v.push(CachedIcon { px: px.clone(), key, used: true, bmp: bmp.clone() });
        Some(bmp)
    }
}

/// Draw a notification's icon into `r`: an app's icon on its uniform tile (unless the user
/// turned uniform icons off), a glyph on a rounded tile. `glyph_font` = an icon-font format of
/// about half the tile's height (None: no glyph). The opacity set on `brush` counts for all of it.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_icon_tiled(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, icon: &Icon, r: D2D_RECT_F, glyph_font: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>) {
    draw_icon_in(None, g, rt, brush, pal, icon, r, glyph_font);
}

/// `draw_icon_tiled` with the icon bitmaps kept in `cache` (made on `rt`'s render target).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw_icon_cached(cache: &IconCache, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, icon: &Icon, r: D2D_RECT_F, glyph_font: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>) {
    draw_icon_in(Some(cache), g, rt, brush, pal, icon, r, glyph_font);
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_icon_in(cache: Option<&IconCache>, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, icon: &Icon, r: D2D_RECT_F, glyph_font: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>) {
    use crate::ui::apptile;
    let Icon::Image(px) = icon else {
        draw_icon(rt, brush, icon, r, glyph_font);
        return;
    };
    if apptile::uniform() {
        // macOS 26: an app's icon always sits on the uniform squircle (the Dock's tile, Design
        // Guidelines › App icons). `r` is the visible tile; the baked cell keeps the icon grid's
        // margin around it, so the cell is a little larger.
        let side = (r.right - r.left).min(r.bottom - r.top);
        let cell = (side / (1.0 - 2.0 * apptile::INSET)).round();
        let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        let c = rf(cx - cell / 2.0, cy - cell / 2.0, cx + cell / 2.0, cy + cell / 2.0);
        let look = apptile::Look::new(pal);
        let bake = || apptile::bake(g, rt, &look, px, cell);
        let bmp = match cache {
            Some(k) => k.get(px, (cell as u32, look.key(), true), bake),
            None => bake(),
        };
        if let Some(bmp) = bmp {
            rt.DrawBitmap(&bmp, Some(&apptile::dest(c, cell)), brush.GetOpacity(), D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            return;
        }
    }
    let plain = || crate::ui::icons::to_bitmap(rt, px);
    let bmp = match cache {
        Some(k) => k.get(px, (0, 0, false), plain),
        None => plain(),
    };
    if let Some(bmp) = bmp {
        draw_image(rt, px, &bmp, r, brush.GetOpacity());
    }
}

/// A notification's icon in `r`: the app's icon as Windows draws it, or a glyph on a coloured
/// rounded square. Banners use `draw_icon_tiled`.
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
pub unsafe fn draw_icon(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, icon: &Icon, r: D2D_RECT_F, glyph_font: Option<&windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>) {
    use windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL;
    match icon {
        Icon::Image(px) => {
            if let Some(bmp) = crate::ui::icons::to_bitmap(rt, px) {
                draw_image(rt, px, &bmp, r, brush.GetOpacity());
            }
        }
        Icon::Glyph(ch, (cr, cg, cb)) => {
            let side = (r.right - r.left).min(r.bottom - r.top);
            brush.SetColor(&col(*cr, *cg, *cb, 1.0));
            rt.FillRoundedRectangle(&rr(r.left, r.top, r.left + side, r.top + side, crate::ui::radii::icon(side)), brush);
            if let Some(f) = glyph_font {
                brush.SetColor(&col(1.0, 1.0, 1.0, 1.0));
                let mut buf = [0u16; 2];
                let t = ch.encode_utf16(&mut buf);
                rt.DrawText(t, f, &rf(r.left, r.top, r.left + side, r.top + side), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }
}

/// An app's icon as Windows draws it (`bmp` made from `px`), its content box filling `r`.
unsafe fn draw_image(rt: &ID2D1RenderTarget, px: &Pixels, bmp: &ID2D1Bitmap, r: D2D_RECT_F, a: f32) {
    // The icon's content box fills the square (padding trimmed off like the Dock's).
    let (x0, y0, x1, y1) = px.bbox;
    let src = (x1 > x0 && y1 > y0).then(|| rf(x0 as f32, y0 as f32, x1 as f32, y1 as f32));
    let (bw, bh) = src.map(|s| (s.right - s.left, s.bottom - s.top)).unwrap_or((px.w as f32, px.h as f32));
    let side = (r.right - r.left).min(r.bottom - r.top);
    let k = side / bw.max(bh).max(1.0);
    let (w, h) = (bw * k, bh * k);
    let (cx, cy) = ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
    let dst = rf(cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0);
    rt.DrawBitmap(bmp, Some(&dst), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, src.as_ref().map(|s| s as *const _));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(id: u64, group: &str, age_s: u64) -> Note {
        let at = Instant::now().checked_sub(std::time::Duration::from_secs(age_s)).unwrap_or_else(Instant::now);
        Note { id, group: group.into(), app: group.into(), title: format!("t{id}"), body: String::new(), icon: Icon::Glyph(G_BELL, BLUE), origin: Origin::Aroot(Act::None), at, clock: (9, 5), day: 0 }
    }

    #[test]
    fn times_read_like_macos() {
        assert_eq!(when(0, (9, 5)), "now");
        assert_eq!(when(59, (9, 5)), "now");
        assert_eq!(when(60, (9, 5)), "1m ago");
        assert_eq!(when(3599, (9, 5)), "59m ago");
        assert_eq!(when(7200, (9, 5)), "2h ago");
        assert_eq!(when(50_000, (9, 5)), "9:05");
    }

    #[test]
    fn groups_are_newest_first_with_every_note() {
        let notes = vec![note(1, "a", 500), note(2, "b", 400), note(3, "a", 300), note(4, "a", 200), note(5, "a", 100), note(6, "c", 50)];
        let g = build_groups(&notes, Instant::now(), |k| k == "b");
        assert_eq!(g.iter().map(|g| g.key.as_str()).collect::<Vec<_>>(), ["c", "a", "b"]);
        assert_eq!(g[1].notes.iter().map(|n| n.id).collect::<Vec<_>>(), [5, 4, 3, 1]);
        assert_eq!(g.iter().map(|g| g.muted).collect::<Vec<_>>(), [false, false, true]);
        assert!(!g[0].notes[0].opens, "a script's note is only text");
    }
}
