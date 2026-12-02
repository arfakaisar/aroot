//! Spotlight: aroot's own search window (menu bar magnifier, Help > Search…, a global hotkey,
//! default Ctrl+Space).
//!
//! One glass shape centred on the menu bar's monitor, its top at ~22% of the screen height:
//! a big search field, and below it (inside the same glass, which grows on a spring) the
//! results grouped under small headers. Look and motion follow macOS Tahoe Spotlight:
//!  - Ctrl+1…4 filter to Applications / Files / Actions / Clipboard (a chip in the field).
//!  - Ctrl+K (or → at the end of the text, or a right-click) shows the selected result's
//!    actions with their shortcuts; the shortcuts also work straight from the results.
//!  - The selection glides between rows; new rows fade in; nothing moves while idle.
//!
//! Windows, like the menus: a glass host (`GlassHost`, DWM blur) behind a per-pixel-alpha
//! layered window that draws everything with software Direct2D. The layered window is
//! activatable; a native EDIT child (never drawn: children of an `UpdateLayeredWindow` window
//! aren't composed) holds the text, so caret keys, selection, clipboard, undo and IME are the
//! system's own. The field is drawn from the EDIT's text and selection.
//!
//! Safety: no timers while closed (the caret blinks and frames run only while open/animating);
//! every query runs on the search worker (`system::search`), icons on the icon loader threads.
//! Closed at once in game mode; the hotkey is `RegisterHotKey`, unregistered with the others.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass, ShellExecuteW, SHObjectProperties, SHOP_FILEPATH};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::system::search::{self, Act, Engine, Filter, Hit, Icon, Kind, Section, Sys, WinEntry};
use crate::system::shell;
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;
use crate::ui::icons;
use crate::util::log;

/// `RegisterHotKey` id (the window that registered it gets WM_HOTKEY; app.rs routes it here).
pub const HOTKEY_ID: i32 = 0xA203;

const CLASS: PCWSTR = w!("arootSpotlight");

// Geometry (DIP).
const W: f32 = 680.0;
const FIELD_H: f32 = 54.0;
const ROW_H: f32 = 40.0;
const ACT_H: f32 = 32.0;
const HEADER_H: f32 = 26.0;
const PAD_T: f32 = 4.0;
const PAD_B: f32 = 8.0;
/// Field text starts here (after the magnifier) and ends this far from the right edge.
const TEXT_X: f32 = 54.0;
const TEXT_R: f32 = 22.0;
/// Rows visible before the list scrolls.
const MAX_ROWS: f32 = 9.5;
/// Field top, as a share of the monitor height (macOS: about a quarter down).
const TOP_SHARE: f32 = 0.22;
const SHADOW: f32 = 32.0;

// Motion (s).
const FADE_IN: f32 = 0.12;
const FADE_OUT: f32 = 0.10;
/// Glass height: a critically damped spring (no bounce), settles in ~0.25 s.
const SPRING_W: f32 = 26.0;
const GLIDE: f32 = 0.11;
const ROW_FADE: f32 = 0.14;
const ROW_STAGGER: f32 = 0.012;
const SLIDE: f32 = 0.16;

const WM_SPOT_RESULTS: u32 = WM_APP + 60;
const WM_SPOT_ICONS: u32 = WM_APP + 61;
const WM_SPOT_LAUNCH: u32 = WM_APP + 62;
const WM_SPOT_HIDE: u32 = WM_APP + 64;
const WM_SPOT_SYNC: u32 = WM_APP + 65;
const TIMER_ANIM: usize = 1;
const TIMER_CARET: usize = 2;

const EM_GETSEL: u32 = 0x00B0;
const EM_SETSEL: u32 = 0x00B1;
const EM_REPLACESEL: u32 = 0x00C2;
const EM_LIMITTEXT: u32 = 0x00C5;
const EN_CHANGE: u32 = 0x0300;

fn spring(t: f32) -> f32 {
    let x = SPRING_W * t.max(0.0);
    1.0 - (1.0 + x) * (-x).exp()
}

// ---------------------------------------------------------------- actions

/// What can be done with a result (the action list, and the shortcuts that run them directly).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Primary,
    Admin,
    Reveal,
    OpenWith,
    Properties,
    Terminal,
    CloseWindow,
    Vault,
    Copy,
}

struct ActRow {
    action: Action,
    label: String,
    hint: &'static str,
    glyph: char,
}

fn runnable(path: &str) -> bool {
    let l = path.to_lowercase();
    [".exe", ".lnk", ".bat", ".cmd", ".msc", ".cpl", ".ps1"].iter().any(|e| l.ends_with(e))
}

fn primary_label(h: &Hit) -> (String, char) {
    match &h.act {
        Act::Open(_) if h.kind == Kind::Folder => ("Open".into(), '\u{E838}'),
        Act::Open(_) if matches!(h.kind, Kind::Web | Kind::Explorer) => ("Open".into(), '\u{E774}'),
        Act::Open(_) => ("Open".into(), '\u{E8A7}'),
        Act::Copy(_) => ("Copy Result".into(), '\u{E8C8}'),
        Act::Window(_) => ("Switch To".into(), '\u{E8A7}'),
        Act::Project { .. } => crate::features::ext::project_verb().map_or(("Open Terminal Here".into(), '\u{E756}'), |(t, g)| (t.into(), g)),
        Act::System(_) => (h.name.clone(), '\u{E768}'),
        Act::Clip(_) => ("Copy Again".into(), '\u{E8C8}'),
        Act::Shell(_) => ("Run in Terminal".into(), '\u{E756}'),
    }
}

/// The action list for a result, primary first.
fn actions(h: &Hit) -> Vec<ActRow> {
    let (label, glyph) = primary_label(h);
    let mut v = vec![ActRow { action: Action::Primary, label, hint: "Enter", glyph }];
    let a = |action, label: &str, hint, glyph| ActRow { action, label: label.to_string(), hint, glyph };
    let path = h.path.as_deref();
    match (&h.act, h.kind) {
        (Act::Window(_), _) => v.push(a(Action::CloseWindow, "Close Window", "Ctrl+W", '\u{E711}')),
        (Act::Project { vault, .. }, _) => {
            v.push(a(Action::Reveal, "Open in File Explorer", "Ctrl+Enter", '\u{E838}'));
            v.push(a(Action::Terminal, "Open in Terminal", "Ctrl+T", '\u{E756}'));
            if vault.is_some() {
                v.push(a(Action::Vault, "Open Vault in Obsidian", "", '\u{E8F1}'));
            }
        }
        _ => {
            if let Some(p) = path {
                if runnable(p) || h.kind == Kind::App {
                    v.push(a(Action::Admin, "Run as Administrator", "Ctrl+Shift+Enter", '\u{E7EF}'));
                }
                if h.kind != Kind::App && h.kind != Kind::Folder {
                    v.push(a(Action::OpenWith, "Open With…", "Ctrl+O", '\u{E7AC}'));
                }
                v.push(a(Action::Reveal, "Show in File Explorer", "Ctrl+Enter", '\u{E838}'));
                if h.kind == Kind::Folder {
                    v.push(a(Action::Terminal, "Open in Terminal", "Ctrl+T", '\u{E756}'));
                }
            }
        }
    }
    let copy_label = match (&h.act, h.kind) {
        (Act::Window(_), _) => Some("Copy Title"),
        (Act::Copy(_), _) | (Act::Clip(_), _) => None,
        (Act::Open(_), Kind::Setting) => Some("Copy Link"),
        (Act::Open(_), Kind::Web) => Some("Copy Link"),
        _ if path.is_some() => Some("Copy Path"),
        _ => None,
    };
    if let Some(l) = copy_label.filter(|_| !h.copy.is_empty()) {
        v.push(a(Action::Copy, l, "Ctrl+C", '\u{E8C8}'));
    }
    if path.is_some() && !matches!(h.act, Act::Project { .. }) {
        v.push(a(Action::Properties, "Properties", "Alt+Enter", '\u{E946}'));
    }
    v
}

fn exec(verb: Option<&str>, file: &str, params: Option<&str>, dir: Option<&str>) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let v = verb.map(HSTRING::from);
        let f = HSTRING::from(file);
        let p = params.map(HSTRING::from);
        let d = dir.map(HSTRING::from);
        let pc = |h: &Option<HSTRING>| h.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null());
        let r = ShellExecuteW(None, pc(&v), &f, pc(&p), pc(&d), SW_SHOWNORMAL);
        let ok = r.0 as isize > 32;
        if !ok {
            log(&format!("spotlight: could not run {file}"));
        }
        ok
    }
}

fn wt_available() -> bool {
    std::env::var_os("LOCALAPPDATA").is_some_and(|l| std::path::Path::new(&l).join("Microsoft\\WindowsApps\\wt.exe").exists())
}

/// A terminal in `dir` (Windows Terminal when installed, else PowerShell), optionally running
/// `cmd` and staying open.
fn terminal(dir: &str, cmd: Option<&str>) {
    let ps = |c: &str| format!("-NoExit -Command \"{}\"", c.replace('"', "\\\""));
    if wt_available() {
        let args = match cmd {
            // In wt's command line `;` separates wt commands: escape it.
            Some(c) => format!("-w new -d \"{dir}\" pwsh {}", ps(c).replace(';', "\\;")),
            None => format!("-w new -d \"{dir}\""),
        };
        if exec(None, "wt.exe", Some(&args), Some(dir)) {
            return;
        }
    }
    let args = cmd.map(ps).unwrap_or_else(|| "-NoExit".into());
    if !exec(None, "pwsh.exe", Some(&args), Some(dir)) {
        exec(None, "powershell.exe", Some(&args), Some(dir));
    }
}

fn home() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
}

/// Run an action (UI thread, posted out of the key handler while Spotlight still has the
/// foreground, so a started app may take it over).
fn perform(h: &Hit, action: Action) {
    let path = h.path.clone();
    match action {
        Action::Primary => match &h.act {
            Act::Open(t) => {
                shell::shell_open(t, None);
            }
            Act::Copy(v) => search::copy_text(v),
            Act::Window(w) => shell::activate_window(HWND(*w as *mut _)),
            Act::Project { path, name, git, vault } => {
                let p = crate::features::projects::Project {
                    name: name.clone(),
                    path: path.clone(),
                    git: *git,
                    branch: None,
                    vault: vault.clone(),
                    places: Vec::new(),
                };
                let s = crate::features::settings::Settings::load();
                crate::features::projects::open(&p, &s);
            }
            Act::System(sys) => {
                use windows::Win32::System::Shutdown::*;
                match sys {
                    Sys::Lock => shell::lock(),
                    Sys::Sleep => shell::sleep(),
                    Sys::Restart => crate::ui::dialog::confirm_exit(EWX_REBOOT),
                    Sys::ShutDown => crate::ui::dialog::confirm_exit(EWX_SHUTDOWN | EWX_POWEROFF),
                    Sys::LogOut => crate::ui::dialog::confirm_exit(EWX_LOGOFF),
                    Sys::EmptyTrash => shell::empty_recycle_bin(HWND(CTRL.with(|c| c.get()) as *mut _)),
                }
            }
            // Handled on the search worker (it holds the history items).
            Act::Clip(_) => {}
            Act::Shell(cmd) => {
                let c = cmd.trim();
                if c.to_lowercase().starts_with("shell:") {
                    shell::shell_open(c, None);
                } else {
                    terminal(&home(), Some(c));
                }
            }
        },
        Action::Admin => {
            if let Some(p) = path {
                exec(Some("runas"), &p, None, None);
            }
        }
        Action::Reveal => {
            if let Some(p) = path {
                shell::shell_open("explorer.exe", Some(&format!("/select,\"{p}\"")));
            }
        }
        Action::OpenWith => {
            if let Some(p) = path {
                exec(None, "rundll32.exe", Some(&format!("shell32.dll,OpenAs_RunDLL {p}")), None);
            }
        }
        Action::Properties => {
            if let Some(p) = path {
                unsafe {
                    let _ = SHObjectProperties(None, SHOP_FILEPATH, &HSTRING::from(p), PCWSTR::null());
                }
            }
        }
        Action::Terminal => {
            if let Some(p) = path {
                let dir = if std::path::Path::new(&p).is_dir() { p } else { std::path::Path::new(&p).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or(p) };
                terminal(&dir, None);
            }
        }
        Action::CloseWindow => {
            if let Act::Window(w) = h.act {
                shell::close_window(HWND(w as *mut _));
            }
        }
        Action::Vault => {
            if let Act::Project { vault: Some(v), .. } = &h.act {
                crate::features::projects::open_vault(v);
            }
        }
        Action::Copy => search::copy_text(&h.copy),
    }
}

// ---------------------------------------------------------------- the drawing

enum Line {
    Header(String),
    Hit(Hit),
}

struct Row {
    line: Line,
    /// Pixels from the top of the list content.
    top: f32,
    bottom: f32,
    /// Name and subtitle fitted to the row (normal, selected width), UTF-16: made when the row
    /// is first drawn, so once per result set and scale instead of every frame.
    fit: [OnceCell<(Vec<u16>, Vec<u16>)>; 2],
    /// More than one action (the selected row shows the way to them).
    more: OnceCell<bool>,
}

impl Row {
    fn new(line: Line, top: f32, bottom: f32) -> Row {
        Row { line, top, bottom, fit: Default::default(), more: OnceCell::new() }
    }
}

/// Everything that draws (no windows: `render_png` uses it on its own).
struct View {
    gfx: Gfx,
    pal: Palette,
    s: f32,
    surf: Surface,
    f_field: IDWriteTextFormat,
    f_name: IDWriteTextFormat,
    f_sub: IDWriteTextFormat,
    f_header: IDWriteTextFormat,
    f_hint: IDWriteTextFormat,
    f_chip: IDWriteTextFormat,
    f_glyph: IDWriteTextFormat,
    f_tile: IDWriteTextFormat,
    f_small_glyph: IDWriteTextFormat,
    /// Field text and selection (UTF-16 indices; `caret` is the moving end).
    text: String,
    sel: (u32, u32),
    caret: u32,
    caret_on: bool,
    focused: bool,
    scroll_x: f32,
    filter: Filter,
    rows: Vec<Row>,
    content_h: f32,
    scroll: f32,
    selected: Option<usize>,
    /// The action list (the result it belongs to, its rows, the selected one).
    acts: Option<(Hit, Vec<ActRow>, usize)>,
    /// Sliding between the results and the action list: (start, towards the actions).
    slide: Option<(Instant, bool)>,
    /// The highlight glides from this content y (results or actions) since this moment.
    glide: Option<(Instant, f32)>,
    /// Rows that just arrived fade in: row index -> stagger order; since `fresh_t0`.
    fresh: HashMap<usize, usize>,
    fresh_t0: Option<Instant>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    /// Glass size in pixels (h animates).
    w: f32,
    h: f32,
    margin: f32,
}

impl View {
    fn new(pal: Palette, s: f32) -> Result<View> {
        let gfx = crate::ui::dialog::shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = gfx.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let mut v = View {
            pal,
            s: 0.0,
            surf,
            f_field: f.clone(),
            f_name: f.clone(),
            f_sub: f.clone(),
            f_header: f.clone(),
            f_hint: f.clone(),
            f_chip: f.clone(),
            f_glyph: f.clone(),
            f_tile: f.clone(),
            f_small_glyph: f,
            gfx,
            text: String::new(),
            sel: (0, 0),
            caret: 0,
            caret_on: true,
            focused: true,
            scroll_x: 0.0,
            filter: Filter::All,
            rows: Vec::new(),
            content_h: 0.0,
            scroll: 0.0,
            selected: None,
            acts: None,
            slide: None,
            glide: None,
            fresh: HashMap::new(),
            fresh_t0: None,
            bitmaps: HashMap::new(),
            w: 0.0,
            h: 0.0,
            margin: 0.0,
        };
        v.set_scale(s)?;
        Ok(v)
    }

    fn set_scale(&mut self, s: f32) -> Result<()> {
        if (s - self.s).abs() < 0.001 {
            return Ok(());
        }
        let g = &self.gfx;
        self.f_field = g.text_format_scaled(22.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_name = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_sub = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_header = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_hint = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_chip = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_glyph = g.icon_format((20.0 * s).round())?;
        self.f_tile = g.icon_format((20.0 * s).round())?;
        self.f_small_glyph = g.icon_format((16.0 * s).round())?;
        unsafe {
            let _ = self.f_hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING);
        }
        self.s = s;
        self.w = (W * s).round();
        self.margin = (SHADOW * s).ceil();
        self.bitmaps.clear();
        for r in &mut self.rows {
            r.fit = Default::default();
        }
        Ok(())
    }

    fn icon_px(&self) -> i32 {
        (32.0 * self.s).round() as i32
    }

    fn field_h(&self) -> f32 {
        (FIELD_H * self.s).round()
    }

    fn set_sections(&mut self, sections: Vec<Section>) {
        let s = self.s;
        self.rows.clear();
        let mut y = 0.0;
        for sec in sections {
            let hh = (HEADER_H * s).round();
            self.rows.push(Row::new(Line::Header(sec.title), y, y + hh));
            y += hh;
            for h in sec.hits {
                let rh = (ROW_H * s).round();
                self.rows.push(Row::new(Line::Hit(h), y, y + rh));
                y += rh;
            }
        }
        self.content_h = y;
    }

    fn hit(&self, i: usize) -> Option<&Hit> {
        match self.rows.get(i).map(|r| &r.line) {
            Some(Line::Hit(h)) => Some(h),
            _ => None,
        }
    }

    fn first_hit(&self) -> Option<usize> {
        (0..self.rows.len()).find(|&i| self.hit(i).is_some())
    }

    fn act_h(&self) -> f32 {
        (ACT_H * self.s).round()
    }

    /// Content height of what the list shows now (results or actions).
    fn shown_content_h(&self) -> f32 {
        match &self.acts {
            Some((_, rows, _)) => (HEADER_H * self.s).round() + rows.len() as f32 * self.act_h(),
            None => self.content_h,
        }
    }

    /// The glass height for the current content, the list capped at `max_list` pixels.
    fn target_h(&self, max_list: f32) -> f32 {
        if self.rows.is_empty() && self.acts.is_none() {
            return self.field_h();
        }
        let s = self.s;
        (self.field_h() + PAD_T * s + self.shown_content_h().min(max_list) + PAD_B * s).round()
    }

    fn list_top(&self) -> f32 {
        self.field_h() + (PAD_T * self.s).round()
    }

    /// Visible list height at the current glass height.
    fn view_h(&self) -> f32 {
        (self.h - self.list_top() - (PAD_B * self.s).round()).max(0.0)
    }

    fn max_scroll(&self) -> f32 {
        (self.shown_content_h() - self.view_h()).max(0.0)
    }

    fn scroll_by(&mut self, d: f32) {
        self.scroll = clampf(self.scroll + d, 0.0, self.max_scroll());
    }

    /// Content y of the highlight's top now (results or actions).
    fn sel_y(&self) -> Option<f32> {
        match &self.acts {
            Some((_, _, i)) => Some((HEADER_H * self.s).round() + *i as f32 * self.act_h()),
            None => self.selected.and_then(|i| self.rows.get(i)).map(|r| r.top),
        }
    }

    /// Start the highlight's glide from where it is now (before the selection changes).
    fn begin_glide(&mut self) {
        if crate::ui::appearance::reduce_motion() {
            self.glide = None;
            return;
        }
        if let Some(y) = self.glide_y().or_else(|| self.sel_y()) {
            self.glide = Some((Instant::now(), y));
        }
    }

    /// Where the highlight is drawn: on its way from the glide start to the selected row.
    fn glide_y(&self) -> Option<f32> {
        let to = self.sel_y()?;
        match self.glide {
            Some((t0, from)) => {
                let t = t0.elapsed().as_secs_f32() / GLIDE;
                Some(if t >= 1.0 { to } else { from + (to - from) * ease_out(t) })
            }
            None => Some(to),
        }
    }

    /// Scroll so the selected row (and its section header, for the first row) is in view.
    fn reveal_selected(&mut self) {
        if self.acts.is_some() {
            return;
        }
        let Some(i) = self.selected else { return };
        let Some(r) = self.rows.get(i) else { return };
        let mut top = r.top;
        if i > 0 && matches!(self.rows[i - 1].line, Line::Header(_)) {
            top = self.rows[i - 1].top;
        }
        let vh = self.view_h();
        if top < self.scroll {
            self.scroll = top;
        } else if r.bottom > self.scroll + vh {
            self.scroll = r.bottom - vh;
        }
        self.scroll = clampf(self.scroll, 0.0, self.max_scroll());
    }

    fn move_sel(&mut self, dir: i32) {
        self.begin_glide();
        if let Some((_, rows, i)) = &mut self.acts {
            let n = rows.len() as i32;
            if n > 0 {
                *i = (*i as i32 + dir.signum()).rem_euclid(n) as usize;
            }
            return;
        }
        let hits: Vec<usize> = (0..self.rows.len()).filter(|&i| self.hit(i).is_some()).collect();
        if hits.is_empty() {
            return;
        }
        let pos = self.selected.and_then(|c| hits.iter().position(|&i| i == c));
        let n = hits.len() as i32;
        let next = match pos {
            None => {
                if dir > 0 {
                    0
                } else {
                    n - 1
                }
            }
            // No wrap for page moves; arrows wrap like macOS.
            Some(p) if dir.abs() > 1 => (p as i32 + dir).clamp(0, n - 1),
            Some(p) => (p as i32 + dir).rem_euclid(n),
        };
        self.selected = Some(hits[next as usize]);
        self.reveal_selected();
    }

    /// Row (results) or action index under a surface y.
    fn row_at(&self, y: f32) -> Option<usize> {
        let m = self.margin;
        let lt = m + self.list_top();
        if y < lt || y > lt + self.view_h() {
            return None;
        }
        let cy = y - lt + self.scroll;
        if let Some((_, rows, _)) = &self.acts {
            let i = ((cy - (HEADER_H * self.s).round()) / self.act_h()).floor();
            return (i >= 0.0 && (i as usize) < rows.len()).then_some(i as usize);
        }
        self.rows.iter().position(|r| cy >= r.top && cy < r.bottom).filter(|&i| self.hit(i).is_some())
    }

    fn text16(&self) -> Vec<u16> {
        self.text.encode_utf16().collect()
    }

    fn layout(&self) -> Option<IDWriteTextLayout> {
        let t = self.text16();
        unsafe { self.gfx.dw.CreateTextLayout(&t, &self.f_field, 100_000.0, self.field_h()).ok() }
    }

    /// x of a text position inside the layout, and the line's top + height.
    fn pos_x(layout: &IDWriteTextLayout, i: u32) -> (f32, f32, f32) {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = layout.HitTestTextPosition(i, false, &mut x, &mut y, &mut m);
        }
        (x, m.top, m.height)
    }

    /// Width of the filter chip in the field (0 = none), gap included.
    fn chip_w(&self) -> f32 {
        if self.filter == Filter::All {
            return 0.0;
        }
        (self.gfx.measure(&self.f_chip, self.filter.label()) + 22.0 * self.s + 8.0 * self.s).round()
    }

    /// Where the field text starts (surface x).
    fn text_x(&self) -> f32 {
        self.margin + TEXT_X * self.s + self.chip_w()
    }

    /// Text position under x (surface pixels).
    fn index_at(&self, x: f32) -> u32 {
        let Some(l) = self.layout() else { return 0 };
        let lx = x - self.text_x() + self.scroll_x;
        let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
        let mut m = DWRITE_HIT_TEST_METRICS::default();
        unsafe {
            let _ = l.HitTestPoint(lx, self.field_h() / 2.0, &mut trailing, &mut inside, &mut m);
        }
        m.textPosition + if trailing.as_bool() { m.length } else { 0 }
    }

    fn text_w(&self) -> f32 {
        self.w - (TEXT_X + TEXT_R) * self.s - self.chip_w()
    }

    /// Keep the caret inside the field.
    fn fit_scroll(&mut self) {
        let Some(l) = self.layout() else { return };
        let (cx, _, _) = Self::pos_x(&l, self.caret);
        let mut tm = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut tm);
        }
        let area = self.text_w() - 2.0 * self.s;
        if tm.widthIncludingTrailingWhitespace <= area {
            self.scroll_x = 0.0;
            return;
        }
        if cx - self.scroll_x > area {
            self.scroll_x = cx - area;
        } else if cx < self.scroll_x {
            self.scroll_x = (cx - area * 0.3).max(0.0);
        }
        self.scroll_x = clampf(self.scroll_x, 0.0, (tm.widthIncludingTrailingWhitespace - area).max(0.0));
    }

    /// The results <-> actions slide: progress towards the action list (0..1).
    fn slide_k(&self) -> f32 {
        match self.slide {
            Some((t0, to_acts)) => {
                let e = ease_out(t0.elapsed().as_secs_f32() / SLIDE);
                if to_acts {
                    e
                } else {
                    1.0 - e
                }
            }
            None => {
                if self.acts.is_some() {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }

    /// Draw into the surface (sized for the glass + shadow margin by the caller). `k` scales
    /// around the glass centre (open/close motion); `backdrop` paints a stand-in wallpaper
    /// (PNG checks only: on screen the blur sits behind).
    fn render(&mut self, k: f32, backdrop: bool) {
        let s = self.s;
        let m = self.margin;
        let (gw, gh) = (self.w, self.h);
        let pal = self.pal;
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(self.surf.w as f32, self.surf.h as f32), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32), &br);
                }
                // PNG checks: the DWM face is simulated over the backdrop's middle colour.
                set_sim_backdrop(Some(col((a.r + b.r) / 2.0, (a.g + b.g) / 2.0, (a.b + b.b) / 2.0, 1.0)));
            }
            if (k - 1.0).abs() > 0.0005 {
                rt.SetTransform(&Matrix3x2::scale_around(k, k, Vector2 { X: m + gw / 2.0, Y: m + gh / 2.0 }));
            }
            let radius = self.field_h() / 2.0;
            let glass = rf(m, m, m + gw, m + gh);
            // A big surface: a touch more tint than a menu (HIG: larger glass is more opaque).
            let tint = with_a(pal.menu_glass, (pal.menu_glass.a + 0.06).min(1.0));
            draw_glass(&self.gfx, &rt, glass, radius, s, &pal, tint, true);
            let Ok(brush) = rt.CreateSolidColorBrush(&pal.text, None) else {
                let _ = rt.EndDraw(None, None);
                return;
            };
            self.draw_field(&rt, &brush);
            // Results / actions.
            let fh = self.field_h();
            if (!self.rows.is_empty() || self.acts.is_some()) && gh > fh + 1.0 {
                brush.SetColor(&pal.separator);
                let y = (m + fh).round() + 0.5;
                rt.DrawLine(pt(m + 16.0 * s, y), pt(m + gw - 16.0 * s, y), &brush, 1.0, None);
                let lt = m + self.list_top();
                let vb = lt + self.view_h();
                rt.PushAxisAlignedClip(&rf(m, lt, m + gw, vb), D2D1_ANTIALIAS_MODE_ALIASED);
                let sk = self.slide_k();
                let shift = 0.22 * gw;
                if sk < 1.0 {
                    self.draw_results(&rt, &brush, lt, vb, -shift * sk, 1.0 - sk);
                }
                if sk > 0.0 && self.acts.is_some() {
                    self.draw_actions(&rt, &brush, lt, vb, shift * (1.0 - sk), sk);
                }
                rt.PopAxisAlignedClip();
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
    }

    unsafe fn draw_field(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
        let pal = &self.pal;
        let fh = self.field_h();
        // Magnifier.
        brush.SetColor(&pal.text2);
        let mag: Vec<u16> = "\u{E721}".encode_utf16().collect();
        rt.DrawText(&mag, &self.f_glyph, &rf(m + 12.0 * s, m, m + 46.0 * s, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        // Filter chip (Ctrl+1…4).
        if self.filter != Filter::All {
            let cw = self.chip_w() - 8.0 * s;
            let ch = (26.0 * s).round();
            let cx = (m + TEXT_X * s).round();
            let cy = (m + (fh - ch) / 2.0).round();
            let mut bg = pal.accent;
            bg.a = if pal.dark { 0.30 } else { 0.16 };
            brush.SetColor(&bg);
            rt.FillRoundedRectangle(&rr(cx, cy, cx + cw, cy + ch, ch / 2.0), brush);
            brush.SetColor(&if pal.dark { col(1.0, 1.0, 1.0, 0.92) } else { pal.accent });
            let v: Vec<u16> = self.filter.label().encode_utf16().collect();
            rt.DrawText(&v, &self.f_chip, &rf(cx + 11.0 * s, cy, cx + cw, cy + ch), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        }
        // Field text.
        let x0 = self.text_x();
        let x1 = m + gw - TEXT_R * s;
        rt.PushAxisAlignedClip(&rf(x0 - 2.0 * s, m, x1, m + fh), D2D1_ANTIALIAS_MODE_ALIASED);
        let caret_w = (2.0 * s).round().max(1.0);
        if self.text.is_empty() {
            brush.SetColor(&pal.text2);
            let ph = match self.filter {
                Filter::All => "Spotlight Search".to_string(),
                Filter::Clipboard => "Search Clipboard History".to_string(),
                f => format!("Search {}", f.label()),
            };
            let ph: Vec<u16> = ph.encode_utf16().collect();
            let px0 = x0 + caret_w + 1.0;
            rt.DrawText(&ph, &self.f_field, &rf(px0, m, x1, m + fh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if self.focused && self.caret_on {
                let ch = (26.0 * s).round();
                brush.SetColor(&pal.accent);
                let cy = (m + (fh - ch) / 2.0).round();
                rt.FillRectangle(&rf(x0.round(), cy, x0.round() + caret_w, cy + ch), brush);
            }
        } else if let Some(l) = self.layout() {
            let ox = x0 - self.scroll_x;
            let (a, b) = self.sel;
            if a != b {
                let (xa, top, hgt) = Self::pos_x(&l, a.min(b));
                let (xb, _, _) = Self::pos_x(&l, a.max(b));
                let mut c = pal.accent;
                c.a = if self.focused { 0.32 } else { 0.16 };
                brush.SetColor(&c);
                rt.FillRectangle(&rf(ox + xa, m + top, ox + xb, m + top + hgt), brush);
            }
            brush.SetColor(&pal.text);
            rt.DrawTextLayout(pt(ox, m), &l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            if a == b && self.focused && self.caret_on {
                let (cx, top, hgt) = Self::pos_x(&l, self.caret);
                brush.SetColor(&pal.accent);
                let x = (ox + cx).round();
                rt.FillRectangle(&rf(x, (m + top).round(), x + caret_w, (m + top + hgt).round()), brush);
            }
        }
        rt.PopAxisAlignedClip();
    }

    /// Fade-in of a fresh row (1 = settled).
    fn row_alpha(&self, i: usize) -> f32 {
        match (self.fresh.get(&i), self.fresh_t0) {
            (Some(&order), Some(t0)) => {
                let t = t0.elapsed().as_secs_f32() - order as f32 * ROW_STAGGER;
                ease_out(t / ROW_FADE)
            }
            _ => 1.0,
        }
    }

    unsafe fn draw_results(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, vb: f32, dx: f32, a: f32) {
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
        let pal = &self.pal;
        let visible = |r: &Row| {
            let (t, b) = (lt + r.top - self.scroll, lt + r.bottom - self.scroll);
            (b >= lt && t <= vb).then_some((t, b))
        };
        for (i, r) in self.rows.iter().enumerate() {
            let Some((t, b)) = visible(r) else { continue };
            let ra = self.row_alpha(i);
            let (t, b) = (t + (1.0 - ra) * 6.0 * s, b + (1.0 - ra) * 6.0 * s);
            match &r.line {
                Line::Header(title) => {
                    brush.SetColor(&with_a(pal.text2, pal.text2.a * a * ra));
                    let v: Vec<u16> = title.encode_utf16().collect();
                    rt.DrawText(&v, &self.f_header, &rf(m + 20.0 * s + dx, t + 6.0 * s, m + gw - 20.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                Line::Hit(_) => self.draw_hit(rt, brush, r, false, t, b, dx, a * ra),
            }
        }
        // The highlight (gliding), then the rows under it again in the selected colours.
        let (Some(sel), Some(gy)) = (self.selected, self.glide_y()) else { return };
        let Some(row) = self.rows.get(sel) else { return };
        let ht = lt + gy - self.scroll;
        let hb = ht + (row.bottom - row.top);
        let hr = rf(m + 8.0 * s + dx, ht, m + gw - 8.0 * s + dx, hb);
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(hr.left, hr.top, hr.right, hr.bottom, 10.0 * s), brush);
        rt.PushAxisAlignedClip(&hr, D2D1_ANTIALIAS_MODE_ALIASED);
        for (i, r) in self.rows.iter().enumerate() {
            let Some((t, b)) = visible(r) else { continue };
            if b < ht || t > hb {
                continue;
            }
            if let Line::Hit(h) = &r.line {
                self.draw_hit(rt, brush, r, true, t, b, dx, a);
                if i == sel && self.glide.is_none_or(|(t0, _)| t0.elapsed().as_secs_f32() >= GLIDE) && *r.more.get_or_init(|| actions(h).len() > 1) {
                    // The way to the actions (macOS shows them on the selected row).
                    brush.SetColor(&with_a(pal.on_accent, 0.72 * a));
                    let v: Vec<u16> = "Actions  Ctrl+K".encode_utf16().collect();
                    rt.DrawText(&v, &self.f_hint, &rf(m + gw - 220.0 * s + dx, t, m + gw - 22.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
        }
        rt.PopAxisAlignedClip();
    }

    unsafe fn draw_actions(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, lt: f32, _vb: f32, dx: f32, a: f32) {
        let Some((hit, rows, _)) = &self.acts else { return };
        let s = self.s;
        let m = self.margin;
        let gw = self.w;
        let pal = &self.pal;
        let hh = (HEADER_H * s).round();
        let ah = self.act_h();
        let top0 = lt - self.scroll;
        // Header: "Actions for “Notepad”"
        brush.SetColor(&with_a(pal.text2, pal.text2.a * a));
        let title = format!("Actions for \u{201C}{}\u{201D}", hit.name);
        let title = fit_text(&self.gfx, &self.f_header, &title, gw - 40.0 * s);
        let v: Vec<u16> = title.encode_utf16().collect();
        rt.DrawText(&v, &self.f_header, &rf(m + 20.0 * s + dx, top0 + 6.0 * s, m + gw - 20.0 * s + dx, top0 + hh), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        let sel_y = self.glide_y().unwrap_or(hh);
        let ht = top0 + sel_y;
        brush.SetColor(&with_a(pal.accent, a));
        rt.FillRoundedRectangle(&rr(m + 8.0 * s + dx, ht, m + gw - 8.0 * s + dx, ht + ah, 8.0 * s), brush);
        for (i, r) in rows.iter().enumerate() {
            let t = top0 + hh + i as f32 * ah;
            let b = t + ah;
            // Selected colours where the (gliding) highlight covers the row.
            let on = (t + ah / 2.0 - (ht + ah / 2.0)).abs() < ah / 2.0;
            let (c1, c2) = if on { (pal.on_accent, with_a(pal.on_accent, 0.75)) } else { (pal.text, pal.text2) };
            brush.SetColor(&with_a(c1, c1.a * a));
            let g: Vec<u16> = r.glyph.encode_utf16(&mut [0; 2]).to_vec();
            rt.DrawText(&g, &self.f_small_glyph, &rf(m + 18.0 * s + dx, t, m + 46.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            let v: Vec<u16> = r.label.encode_utf16().collect();
            rt.DrawText(&v, &self.f_name, &rf(m + 56.0 * s + dx, t, m + gw - 180.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            if !r.hint.is_empty() {
                brush.SetColor(&with_a(c2, c2.a * a));
                let h: Vec<u16> = r.hint.encode_utf16().collect();
                rt.DrawText(&h, &self.f_hint, &rf(m + gw - 220.0 * s + dx, t, m + gw - 22.0 * s + dx, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_hit(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, row: &Row, sel: bool, t: f32, b: f32, dx: f32, a: f32) {
        let Line::Hit(h) = &row.line else { return };
        let s = self.s;
        let m = self.margin + dx;
        let gw = self.w;
        let pal = &self.pal;
        // Icon (32 DIP).
        let isz = self.icon_px() as f32;
        let ix = (m + 18.0 * s).round();
        let iy = (t + (b - t - isz) / 2.0).round();
        let ir = rf(ix, iy, ix + isz, iy + isz);
        match &h.icon {
            Icon::Shell(src) => {
                if let Some(Some(bmp)) = self.bitmaps.get(src) {
                    rt.DrawBitmap(bmp, Some(&ir), a, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                }
            }
            Icon::Glyph(ch, (r, g, bl)) => {
                let inset = 1.5 * s;
                let tile = rf(ix + inset, iy + inset, ix + isz - inset, iy + isz - inset);
                if let Some(geo) = self.gfx.squircle(tile.left, tile.top, tile.right, tile.bottom, 6.5 * s) {
                    brush.SetColor(&col(*r as f32 / 255.0, *g as f32 / 255.0, *bl as f32 / 255.0, a));
                    rt.FillGeometry(&geo, brush, None);
                    // Thin top-lit rim, like the dock's icons.
                    brush.SetColor(&col(1.0, 1.0, 1.0, 0.18 * a));
                    rt.DrawGeometry(&geo, brush, 1.0, None);
                }
                brush.SetColor(&col(1.0, 1.0, 1.0, a));
                let v: Vec<u16> = ch.encode_utf16(&mut [0; 2]).to_vec();
                rt.DrawText(&v, &self.f_tile, &tile, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        // Name + subtitle (the selected row leaves room for its "Actions" hint).
        let tx = m + 62.0 * s;
        let tr = m + gw - if sel { 130.0 } else { 20.0 } * s;
        let (c1, c2) = if sel { (pal.on_accent, with_a(pal.on_accent, 0.8)) } else { (pal.text, pal.text2) };
        // The width depends only on the scale and `sel` (`dx` moves both edges).
        let (nv, sv) = row.fit[sel as usize].get_or_init(|| {
            let name = fit_text(&self.gfx, &self.f_name, &h.name, tr - tx);
            let sub = if h.sub.is_empty() {
                String::new()
            } else if h.kind.is_file() {
                middle_fit(&self.gfx, &self.f_sub, &h.sub, tr - tx)
            } else {
                fit_text(&self.gfx, &self.f_sub, &h.sub, tr - tx)
            };
            (name.encode_utf16().collect(), sub.encode_utf16().collect())
        });
        brush.SetColor(&with_a(c1, c1.a * a));
        if h.sub.is_empty() {
            rt.DrawText(nv, &self.f_name, &rf(tx, t, tr, b), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            return;
        }
        let mid = t + (b - t) * 0.52;
        rt.DrawText(nv, &self.f_name, &rf(tx, t + 3.0 * s, tr, mid + 1.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        brush.SetColor(&with_a(c2, c2.a * a));
        rt.DrawText(sv, &self.f_sub, &rf(tx, mid - 1.0 * s, tr, b - 3.0 * s), brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }
}

/// Paths keep their start and end ("~\Documents\…\Project\src").
fn middle_fit(g: &Gfx, fmt: &IDWriteTextFormat, text: &str, max_w: f32) -> String {
    if g.measure(fmt, text) <= max_w {
        return text.to_string();
    }
    let n = text.chars().count();
    let mut keep = n;
    while keep > 6 {
        keep -= 2;
        let t = middle_ellipsis(text, keep);
        if g.measure(fmt, &t) <= max_w {
            return t;
        }
    }
    fit_text(g, fmt, text, max_w)
}

// ---------------------------------------------------------------- the window

#[derive(Clone, Copy, PartialEq)]
enum Fade {
    None,
    In(Instant),
    Out(Instant),
}

struct Spot {
    view: View,
    host: GlassHost,
    bg: HWND,
    fg: HWND,
    edit: HWND,
    font: HFONT,
    font_s: f32,
    engine: Engine,
    /// Made on the first icon request after opening, dropped on hide (its threads exit).
    icons: Option<icons::IconLoader>,
    pending_icons: HashSet<String>,
    /// TIMER_ANIM is running (re-arming it would push its first tick back: with a steady
    /// stream of wheel events the glide would never get a frame).
    anim_timer: bool,
    /// Glass top-left on screen (before the open/close scale).
    gx: i32,
    gy: i32,
    max_list: f32,
    fade: Fade,
    open: bool,
    shown: bool,
    h_from: f32,
    h_to: f32,
    h_t0: Option<Instant>,
    gen: u64,
    /// Generation of the rows on screen (a newer answer for it keeps the selection).
    rows_gen: u64,
    last_mouse: (i32, i32),
    pressed: Option<usize>,
    drag_anchor: Option<u32>,
    launch: Option<(Hit, Action)>,
    sync_queued: bool,
}

thread_local! {
    static ST: RefCell<Option<Spot>> = const { RefCell::new(None) };
    /// (window the hotkey is registered on, last log line)
    static HK: RefCell<(Option<HWND>, String)> = const { RefCell::new((None, String::new())) };
    /// The app's control window (Empty Trash tells it when the bin changed).
    static CTRL: Cell<isize> = const { Cell::new(0) };
}

/// Run `f` on the state unless it is busy (a re-entrant message) or not created.
fn with<R>(f: impl FnOnce(&mut Spot) -> R) -> Option<R> {
    ST.with(|c| match c.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

fn wins() -> Option<(HWND, HWND, HWND)> {
    with(|sp| (sp.bg, sp.fg, sp.edit))
}

pub fn is_open() -> bool {
    with(|sp| sp.open).unwrap_or(false)
}

/// One of Spotlight's windows (so the app treats it as its own, not as a foreground app).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|sp| h == sp.fg || h == sp.bg || h == sp.edit).unwrap_or(false)
}

unsafe fn set_click_through(h: HWND, on: bool) {
    let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
    let want = if on { ex | WS_EX_TRANSPARENT.0 } else { ex & !WS_EX_TRANSPARENT.0 };
    if want != ex {
        SetWindowLongPtrW(h, GWL_EXSTYLE, want as isize);
    }
}

unsafe fn create(pal: &Palette, bd: Option<&Backdrop>, s: f32) -> Result<Spot> {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: hinst.into(),
        hCursor: arrow_cursor(),
        lpszClassName: CLASS,
        ..Default::default()
    };
    RegisterClassExW(&wc);
    let glass_ex = if bd.is_some() { backdrop::EX_STYLE } else { WINDOW_EX_STYLE(0) };
    let base = WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
    let bg = CreateWindowExW(glass_ex | base | WS_EX_NOACTIVATE, CLASS, w!("aroot Spotlight glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(hinst.into()), None)?;
    let fg = CreateWindowExW(WS_EX_LAYERED | base, CLASS, w!("Spotlight"), WS_POPUP, 0, 0, 1, 1, Some(bg), None, Some(hinst.into()), None)?;
    shell::exclude_from_peek(bg);
    shell::exclude_from_peek(fg);
    let edit = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        w!(""),
        WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        0,
        0,
        10,
        10,
        Some(fg),
        None,
        Some(hinst.into()),
        None,
    )?;
    let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
    SendMessageW(edit, EM_LIMITTEXT, Some(WPARAM(400)), None);
    let mut host = GlassHost::new(bd, bg, pal.dark);
    host.set_look(backdrop::Look::Large);
    let view = View::new(*pal, s)?;
    Ok(Spot {
        view,
        host,
        bg,
        fg,
        edit,
        font: HFONT::default(),
        font_s: 0.0,
        engine: Engine::new(fg, WM_SPOT_RESULTS),
        icons: None,
        pending_icons: HashSet::new(),
        anim_timer: false,
        gx: 0,
        gy: 0,
        max_list: 0.0,
        fade: Fade::None,
        open: false,
        shown: false,
        h_from: 0.0,
        h_to: 0.0,
        h_t0: None,
        gen: 0,
        rows_gen: 0,
        last_mouse: (i32::MIN, i32::MIN),
        pressed: None,
        drag_anchor: None,
        launch: None,
        sync_queued: false,
    })
}

enum FrameEnd {
    More,
    Done,
    Hide,
}

impl Spot {
    fn alpha_scale(&self) -> (f32, f32, bool) {
        let reduce = crate::ui::appearance::reduce_motion();
        match self.fade {
            Fade::None => (1.0, 1.0, false),
            Fade::In(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_IN;
                let e = ease_out(t);
                (e, if reduce { 1.0 } else { 0.97 + 0.03 * e }, t < 1.0)
            }
            Fade::Out(t0) => {
                let t = t0.elapsed().as_secs_f32() / FADE_OUT;
                let e = ease_out(t);
                (1.0 - e, if reduce { 1.0 } else { 1.0 - 0.02 * e }, t < 1.0)
            }
        }
    }

    fn animating(&self) -> bool {
        let v = &self.view;
        self.fade != Fade::None || self.h_t0.is_some() || v.slide.is_some() || v.glide.is_some() || v.fresh_t0.is_some()
    }

    /// Start the frame timer (if anything moves); a frame is drawn on the next tick.
    fn ensure_timer(&mut self) {
        if self.animating() && !self.anim_timer {
            self.anim_timer = unsafe { SetTimer(Some(self.fg), TIMER_ANIM, 8, None) } != 0;
        }
    }

    /// Redraw now unless a frame is coming anyway.
    fn refresh(&mut self) {
        if !self.shown {
            return;
        }
        if self.animating() {
            self.ensure_timer();
        } else {
            self.draw();
        }
    }

    fn restart_caret(&mut self) {
        self.view.caret_on = true;
        if self.open {
            unsafe {
                SetTimer(Some(self.fg), TIMER_CARET, GetCaretBlinkTime().clamp(300, 1200), None);
            }
        }
    }

    /// Move the glass towards the height the content needs. `grow_only`: a partial answer (the
    /// index is still coming) never shrinks it, so typing doesn't make the glass pump.
    fn retarget(&mut self, grow_only: bool) {
        let mut to = self.view.target_h(self.max_list);
        if grow_only {
            to = to.max(self.h_to);
        }
        if (to - self.h_to).abs() < 0.5 {
            if self.h_t0.is_none() {
                self.view.h = to;
            }
            self.h_to = to;
            return;
        }
        self.h_from = self.view.h;
        self.h_to = to;
        if crate::ui::appearance::reduce_motion() || !self.shown {
            self.view.h = to;
            self.h_t0 = None;
        } else {
            self.h_t0 = Some(Instant::now());
        }
        self.ensure_timer();
    }

    /// Draw and push one frame (the surface holds the tallest height of the running motion).
    fn draw(&mut self) {
        let (a, k, _) = self.alpha_scale();
        let v = &mut self.view;
        let m = v.margin;
        let tall = v.h.max(if self.h_t0.is_some() { self.h_from.max(self.h_to) } else { 0.0 });
        let _ = v.surf.resize((v.w + 2.0 * m) as i32, (tall + 2.0 * m).ceil() as i32);
        v.fit_scroll();
        v.render(k, false);
        v.surf.present(self.fg, self.gx - m as i32, self.gy - m as i32, (a * 255.0).round() as u8);
        // Blur behind: the same shape, scaled the same way.
        let (gw, gh) = (v.w * k, v.h * k);
        let cx = self.gx as f32 + v.w / 2.0;
        let cy = self.gy as f32 + v.h / 2.0;
        let (x, y) = ((cx - gw / 2.0).round() as i32, (cy - gh / 2.0).round() as i32);
        self.host.place(x, y, gw.round() as i32, gh.round() as i32, v.field_h() / 2.0 * k, true);
        // `place` raises the blur window to the top of the topmost band: put the glass content
        // back above it, or the blur covers everything (seen live: an empty blurred pill).
        unsafe {
            let _ = SetWindowPos(self.fg, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
        }
        self.host.set_opacity(a);
    }

    /// Animation tick.
    fn frame(&mut self) -> FrameEnd {
        if let Some(t0) = self.h_t0 {
            let t = t0.elapsed().as_secs_f32();
            let p = spring(t);
            self.view.h = self.h_from + (self.h_to - self.h_from) * p;
            if (self.h_to - self.view.h).abs() < 0.4 || t > 0.6 {
                self.h_t0 = None;
                self.view.h = self.h_to;
            }
            self.view.scroll = clampf(self.view.scroll, 0.0, self.view.max_scroll());
        }
        let v = &mut self.view;
        if v.slide.is_some_and(|(t0, _)| t0.elapsed().as_secs_f32() >= SLIDE) {
            v.slide = None;
        }
        if v.glide.is_some_and(|(t0, _)| t0.elapsed().as_secs_f32() >= GLIDE) {
            v.glide = None;
        }
        if let Some(t0) = v.fresh_t0 {
            let last = v.fresh.values().max().copied().unwrap_or(0) as f32;
            if t0.elapsed().as_secs_f32() >= ROW_FADE + last * ROW_STAGGER {
                v.fresh_t0 = None;
                v.fresh.clear();
            }
        }
        let (_, _, running) = self.alpha_scale();
        if !running {
            match self.fade {
                Fade::Out(_) => {
                    self.fade = Fade::None;
                    return FrameEnd::Hide;
                }
                Fade::In(_) => self.fade = Fade::None,
                Fade::None => {}
            }
        }
        self.draw();
        if self.animating() {
            FrameEnd::More
        } else {
            // The caller kills the timer.
            self.anim_timer = false;
            FrameEnd::Done
        }
    }

    /// The EDIT sits on the field text (after the chip), so the IME's windows appear there.
    fn place_edit(&self) {
        let s = self.view.s;
        let eh = (30.0 * s).round();
        unsafe {
            let _ = SetWindowPos(
                self.edit,
                None,
                self.view.text_x() as i32,
                (self.view.margin + (self.view.field_h() - eh) / 2.0) as i32,
                self.view.text_w() as i32,
                eh as i32,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn prepare_open(&mut self, pal: &Palette, mon: RECT, s: f32, windows: Vec<WinEntry>) -> bool {
        let reopen = self.shown && matches!(self.fade, Fade::Out(_));
        if self.open && !reopen {
            return false;
        }
        self.view.pal = *pal;
        self.host.set_dark(pal.dark);
        if (s - self.view.s).abs() >= 0.001 {
            // Icons still loading come at the old size: ask again at the new one.
            self.pending_icons.clear();
        }
        let _ = self.view.set_scale(s);
        // Centred on the menu bar's monitor, the field's top ~22% down.
        let mh = mon.bottom - mon.top;
        self.gx = mon.left + ((mon.right - mon.left) as f32 - self.view.w).round() as i32 / 2;
        self.gy = mon.top + (mh as f32 * TOP_SHARE).round() as i32;
        let work = unsafe {
            let hm = MonitorFromRect(&mon, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(hm, &mut mi);
            mi.rcWork
        };
        // Leave room above the dock at the bottom.
        let avail = (work.bottom.min(mon.bottom) - self.gy) as f32 - self.view.field_h() - (96.0 * s);
        self.max_list = clampf((MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s, 3.0 * ROW_H * s, avail.max(3.0 * ROW_H * s));
        self.open = true;
        self.shown = true;
        // Reduce Motion keeps the fade and drops the scale (`alpha_scale`).
        self.fade = Fade::In(Instant::now());
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.h_t0 = None;
        self.h_to = self.view.target_h(self.max_list);
        self.view.h = self.h_to;
        self.view.focused = true;
        self.restart_caret();
        // Fresh windows, the app list, and the remembered query again (files may have changed).
        self.engine.windows(windows);
        self.engine.refresh();
        if !self.view.text.trim().is_empty() || self.view.filter != Filter::All {
            self.gen += 1;
            self.engine.query(self.gen, &self.view.text, self.view.filter);
        }
        unsafe {
            set_click_through(self.fg, false);
            if (self.font_s - s).abs() > 0.001 {
                let f = CreateFontW(-(22.0 * s).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI Variable Display"));
                SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(0)));
                if !self.font.is_invalid() {
                    let _ = DeleteObject(self.font.into());
                }
                self.font = f;
                self.font_s = s;
            }
        }
        self.place_edit();
        self.draw();
        self.ensure_timer();
        true
    }

    fn begin_close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.pressed = None;
        self.drag_anchor = None;
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
            set_click_through(self.fg, true);
        }
        self.fade = Fade::Out(Instant::now());
        self.ensure_timer();
    }

    /// After the fade (or at once): hide both windows.
    fn hidden(&mut self) {
        self.open = false;
        self.shown = false;
        self.fade = Fade::None;
        self.h_t0 = None;
        self.view.acts = None;
        self.view.slide = None;
        self.view.glide = None;
        self.view.fresh_t0 = None;
        self.view.fresh.clear();
        self.engine.idle();
        unsafe {
            let _ = KillTimer(Some(self.fg), TIMER_ANIM);
            let _ = KillTimer(Some(self.fg), TIMER_CARET);
        }
        self.anim_timer = false;
        // Give the memory back while hidden: the pixels (prepare_open draws, and so resizes,
        // before the first present), the loader threads, and every icon except the rows still
        // on the list (the next open shows them on its first frame).
        self.view.surf.release();
        self.icons = None;
        self.pending_icons.clear();
        let keep: HashSet<&str> = self
            .view
            .rows
            .iter()
            .filter_map(|r| match &r.line {
                Line::Hit(Hit { icon: Icon::Shell(src), .. }) => Some(src.as_str()),
                _ => None,
            })
            .collect();
        self.view.bitmaps.retain(|k, _| keep.contains(k.as_str()));
    }

    fn query(&mut self) {
        self.gen += 1;
        let v = &mut self.view;
        if v.text.trim().is_empty() && v.filter == Filter::All {
            v.set_sections(Vec::new());
            v.selected = None;
            v.acts = None;
            self.rows_gen = self.gen;
            self.retarget(false);
        } else {
            self.engine.query(self.gen, &self.view.text, self.view.filter);
        }
    }

    fn set_filter(&mut self, f: Filter) {
        self.view.filter = if self.view.filter == f { Filter::All } else { f };
        self.view.acts = None;
        self.place_edit();
        self.query();
        self.refresh();
    }

    fn apply_results(&mut self) {
        let Some(r) = self.engine.take() else { return };
        // Closed (or closing): nothing to show, no icons to load.
        if r.gen != self.gen || !self.open {
            return;
        }
        let same = r.gen == self.rows_gen;
        let keep = same.then(|| self.view.selected.and_then(|i| self.view.hit(i).map(|h| h.key.clone()))).flatten();
        let old_keys: HashSet<String> = self.view.rows.iter().filter_map(|r| if let Line::Hit(h) = &r.line { Some(h.key.clone()) } else { None }).collect();
        let scroll = self.view.scroll;
        self.view.set_sections(r.sections);
        self.rows_gen = r.gen;
        self.view.selected = keep
            .and_then(|k| (0..self.view.rows.len()).find(|&i| self.view.hit(i).is_some_and(|h| h.key == k)))
            .or_else(|| self.view.first_hit());
        self.view.scroll = if same { scroll } else { 0.0 };
        if !same {
            // A new answer replaces the action list.
            self.view.acts = None;
            self.view.slide = None;
            self.view.glide = None;
        }
        // Rows that weren't there before fade in, top to bottom.
        if self.shown && !crate::ui::appearance::reduce_motion() {
            let mut order = 0;
            let mut fresh = HashMap::new();
            for (i, row) in self.view.rows.iter().enumerate() {
                let new = match &row.line {
                    Line::Hit(h) => !old_keys.contains(&h.key),
                    Line::Header(_) => true,
                };
                if new && order < 14 {
                    fresh.insert(i, order);
                    order += 1;
                }
            }
            // A header stays put when its section was already on screen.
            fresh.retain(|&i, _| match &self.view.rows[i].line {
                Line::Header(_) => self.view.rows.get(i + 1).is_none_or(|n| matches!(&n.line, Line::Hit(h) if !old_keys.contains(&h.key))),
                _ => true,
            });
            if !fresh.is_empty() {
                self.view.fresh = fresh;
                self.view.fresh_t0 = Some(Instant::now());
            }
        }
        self.retarget(!r.complete);
        self.view.reveal_selected();
        self.request_icons();
        self.refresh();
    }

    fn request_icons(&mut self) {
        let px = self.view.icon_px();
        let mut want = Vec::new();
        for r in &self.view.rows {
            if let Line::Hit(Hit { icon: Icon::Shell(src), .. }) = &r.line {
                if !self.view.bitmaps.contains_key(src) && !self.pending_icons.contains(src) {
                    want.push(src.clone());
                }
            }
        }
        if want.is_empty() {
            return;
        }
        let fg = self.fg;
        let loader = self.icons.get_or_insert_with(|| icons::IconLoader::new(fg, WM_SPOT_ICONS));
        for src in want {
            self.pending_icons.insert(src.clone());
            loader.request(&src, vec![px]);
        }
    }

    fn take_icons(&mut self) {
        let rt: ID2D1RenderTarget = (*self.view.surf.rt).clone();
        if self.view.bitmaps.len() > 600 {
            self.view.bitmaps.clear();
        }
        let px = self.view.icon_px();
        for r in self.icons.as_ref().map(|l| l.drain()).unwrap_or_default() {
            let Some((size, p)) = r.px.into_iter().next() else { continue };
            // Asked for before a scale change: the request at the new size is on its way.
            if size != px {
                continue;
            }
            self.pending_icons.remove(&r.req);
            let bmp = p.and_then(|p| icons::to_bitmap(&rt, &p));
            self.view.bitmaps.insert(r.req, bmp);
        }
        self.refresh();
    }

    fn selected_hit(&self) -> Option<Hit> {
        match &self.view.acts {
            Some((h, _, _)) => Some(h.clone()),
            None => self.view.selected.and_then(|i| self.view.hit(i).cloned()),
        }
    }

    /// Show the selected result's actions (or go back to the results).
    fn toggle_actions(&mut self, on: bool) {
        if on == self.view.acts.is_some() {
            return;
        }
        if on {
            let Some(h) = self.view.selected.and_then(|i| self.view.hit(i).cloned()) else { return };
            let rows = actions(&h);
            self.view.acts = Some((h, rows, 0));
        } else {
            self.view.acts = None;
        }
        self.view.glide = None;
        self.view.scroll = 0.0;
        if !crate::ui::appearance::reduce_motion() {
            self.view.slide = Some((Instant::now(), on));
        }
        if !on {
            self.view.reveal_selected();
        }
        self.retarget(false);
        self.refresh();
    }

    /// Run `action` on the selected result (or the chosen action row when `action` is None).
    fn activate(&mut self, action: Option<Action>) {
        let Some(h) = self.selected_hit() else { return };
        let action = match (action, &self.view.acts) {
            (Some(a), _) => a,
            (None, Some((_, rows, i))) => match rows.get(*i) {
                Some(r) => r.action,
                None => return,
            },
            (None, None) => Action::Primary,
        };
        // Only what this result offers (a shortcut for something else does nothing).
        if action != Action::Primary && !actions(&h).iter().any(|r| r.action == action) {
            return;
        }
        // Copies happen here and Spotlight closes; nothing is started.
        match (action, &h.act) {
            (Action::Copy, _) | (Action::Primary, Act::Copy(_)) => {
                let v = if let (Action::Primary, Act::Copy(v)) = (action, &h.act) { v.clone() } else { h.copy.clone() };
                search::copy_text(&v);
                self.begin_close();
                return;
            }
            (Action::Primary, Act::Clip(id)) => {
                self.engine.clip_pick(id);
                self.begin_close();
                return;
            }
            _ => {}
        }
        if action == Action::Primary && !matches!(h.kind, Kind::Web | Kind::Explorer | Kind::Calc | Kind::Convert | Kind::Dev | Kind::Window) {
            self.engine.used(&h.key);
        }
        self.launch = Some((h, action));
        unsafe {
            let _ = PostMessageW(Some(self.fg), WM_SPOT_LAUNCH, WPARAM(0), LPARAM(0));
        }
        self.begin_close();
    }

    /// Tab on a path entry: put it into the field (browse into a folder).
    fn completion(&self) -> Option<String> {
        if self.view.acts.is_some() {
            return None;
        }
        self.view.selected.and_then(|i| self.view.hit(i)).and_then(|h| h.complete.clone())
    }
}

// ---------------------------------------------------------------- public entry points

/// Open Spotlight on the menu bar's monitor (`mon`, scale `s`) with the open `windows` (from the
/// dock). Must run on the UI thread.
pub fn open(pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, windows: Vec<WinEntry>) {
    let exists = ST.with(|c| c.try_borrow().map(|g| g.is_some()).unwrap_or(true));
    if !exists {
        match unsafe { create(pal, bd, s) } {
            Ok(sp) => ST.with(|c| *c.borrow_mut() = Some(sp)),
            Err(e) => {
                log(&format!("spotlight: cannot create the window: {e}"));
                return;
            }
        }
    }
    if with(|sp| sp.prepare_open(pal, mon, s, windows)) != Some(true) {
        return;
    }
    let Some((bg, fg, edit)) = wins() else { return };
    // Outside the borrow: these send WM_ACTIVATE / WM_SETFOCUS back to us.
    unsafe {
        let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(fg, SW_SHOW);
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(edit));
        // A remembered query is selected, so typing replaces it (macOS).
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
    sync_from_edit();
}

/// Fade out (Esc, a click elsewhere, the toggle).
pub fn close() {
    if with(|sp| sp.begin_close()).is_none() {
        if let Some(fg) = ST.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|s| s.fg))) {
            unsafe {
                let _ = PostMessageW(Some(fg), WM_SPOT_HIDE, WPARAM(1), LPARAM(0));
            }
        }
    }
}

/// Hide at once (game mode, display change).
pub fn hide_now() {
    let Some((bg, fg)) = with(|sp| {
        let was = sp.shown;
        sp.hidden();
        was.then_some((sp.bg, sp.fg))
    })
    .flatten() else {
        return;
    };
    unsafe {
        let _ = ShowWindow(fg, SW_HIDE);
        let _ = ShowWindow(bg, SW_HIDE);
    }
}

/// Theme / accent / transparency changed.
pub fn set_palette(pal: &Palette) {
    with(|sp| {
        sp.view.pal = *pal;
        sp.host.set_dark(pal.dark);
        if sp.shown {
            sp.draw();
        }
    });
}

/// DWM restart / display change: rebuild the blur (and close, the geometry is stale).
pub fn recover(bd: Option<&Backdrop>) {
    hide_now();
    with(|sp| sp.host.recover(bd));
}

/// (Un)register the global shortcut on `hwnd` (the app's control window). `spec` like
/// "ctrl+space"; "" / "off" = none. Logs once when the shortcut is taken by another app.
pub fn register_hotkey(hwnd: HWND, on: bool, spec: &str) {
    CTRL.with(|c| c.set(hwnd.0 as isize));
    HK.with(|hk| {
        let mut hk = hk.borrow_mut();
        if let Some(h) = hk.0.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(h), HOTKEY_ID);
            }
        }
        let spec = spec.trim().to_lowercase();
        if !on || hwnd.is_invalid() || spec.is_empty() || matches!(spec.as_str(), "off" | "none" | "false" | "0") {
            return;
        }
        let status = match crate::features::capture::parse_hotkey(&spec) {
            None => format!("spotlight: spotlight_hotkey '{spec}' is not a shortcut (e.g. ctrl+space)"),
            Some((mods, vk)) => unsafe {
                if RegisterHotKey(Some(hwnd), HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                    hk.0 = Some(hwnd);
                    format!("spotlight: {spec} opens Spotlight")
                } else {
                    format!("spotlight: {spec} is taken by another app; change spotlight_hotkey in config.ini")
                }
            },
        };
        if status != hk.1 {
            log(&status);
            hk.1 = status;
        }
    });
}

// ---------------------------------------------------------------- input

fn edit_text(edit: HWND) -> (String, u32, u32) {
    unsafe {
        let n = GetWindowTextLengthW(edit).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(edit, &mut buf).max(0) as usize;
        let (mut a, mut b) = (0u32, 0u32);
        SendMessageW(edit, EM_GETSEL, Some(WPARAM(&mut a as *mut u32 as usize)), Some(LPARAM(&mut b as *mut u32 as isize)));
        (String::from_utf16_lossy(&buf[..got]), a, b)
    }
}

/// Read the EDIT's text + selection into the view; a changed text starts a search.
fn sync_from_edit() {
    let Some((_, _, edit)) = wins() else { return };
    let (text, a, b) = edit_text(edit);
    with(|sp| {
        sp.sync_queued = false;
        let v = &mut sp.view;
        // The caret is the end that moved.
        let caret = if a == b {
            a
        } else if a != v.sel.0 && b == v.sel.1 {
            a
        } else if (a, b) == v.sel {
            v.caret
        } else {
            b
        };
        let changed = text != v.text;
        // Redraw only for a visible change (most keys reach here: arrows at an end, Ctrl, …).
        let moved = (a, b) != v.sel || caret != v.caret || !v.caret_on;
        v.sel = (a, b);
        v.caret = caret;
        if changed {
            v.text = text;
            v.acts = None;
            sp.query();
        }
        sp.restart_caret();
        if changed || moved {
            sp.refresh();
        }
    });
}

/// Ask for a sync after the EDIT handled a message (coalesced).
fn queue_sync() {
    let fg = with(|sp| {
        if sp.sync_queued {
            None
        } else {
            sp.sync_queued = true;
            Some(sp.fg)
        }
    })
    .flatten();
    if let Some(fg) = fg {
        unsafe {
            let _ = PostMessageW(Some(fg), WM_SPOT_SYNC, WPARAM(0), LPARAM(0));
        }
    }
}

fn key_down(k: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(k.0 as i32) < 0 }
}

/// Start of the word before `i` (Ctrl+Backspace, double-click).
fn word_start(t: &[u16], i: usize) -> usize {
    let is_space = |c: u16| char::from_u32(c as u32).is_some_and(|c| !c.is_alphanumeric());
    let mut j = i.min(t.len());
    while j > 0 && is_space(t[j - 1]) {
        j -= 1;
    }
    while j > 0 && !is_space(t[j - 1]) {
        j -= 1;
    }
    j
}

fn word_end(t: &[u16], i: usize) -> usize {
    let is_space = |c: u16| char::from_u32(c as u32).is_some_and(|c| !c.is_alphanumeric());
    let mut j = i.min(t.len());
    while j < t.len() && !is_space(t[j]) {
        j += 1;
    }
    j
}

/// Put `text` into the field with the caret at the end (Tab completion).
fn set_field(edit: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(edit, &HSTRING::from(text));
        let n = text.encode_utf16().count();
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(n)), Some(LPARAM(n as isize)));
    }
    sync_from_edit();
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    match msg {
        // The mouse belongs to the window (it maps clicks with DirectWrite, which drew the text).
        WM_NCHITTEST => return LRESULT(HTTRANSPARENT as isize),
        // Alt+Return: Properties.
        WM_SYSKEYDOWN if wp.0 == VK_RETURN.0 as usize => {
            with(|sp| sp.activate(Some(Action::Properties)));
            return LRESULT(0);
        }
        WM_SYSCHAR if wp.0 == 0x0D => return LRESULT(0),
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            let ctrl = key_down(VK_CONTROL);
            let shift = key_down(VK_SHIFT);
            let in_acts = with(|sp| sp.view.acts.is_some()).unwrap_or(false);
            let mut moved = None;
            match vk {
                VK_DOWN => moved = Some(1),
                VK_UP => moved = Some(-1),
                VK_TAB => {
                    if !shift {
                        if let Some(c) = with(|sp| sp.completion()).flatten() {
                            set_field(hwnd, &c);
                            return LRESULT(0);
                        }
                    }
                    moved = Some(if shift { -1 } else { 1 });
                }
                VK_NEXT => moved = Some(8),
                VK_PRIOR => moved = Some(-8),
                VK_RETURN => {
                    let a = if in_acts {
                        None
                    } else if ctrl && shift {
                        Some(Action::Admin)
                    } else if ctrl {
                        Some(Action::Reveal)
                    } else {
                        Some(Action::Primary)
                    };
                    with(|sp| sp.activate(a));
                    return LRESULT(0);
                }
                VK_ESCAPE => {
                    // Back from the actions; then clear the text; then the filter; then close.
                    if in_acts {
                        with(|sp| sp.toggle_actions(false));
                    } else if GetWindowTextLengthW(hwnd) > 0 {
                        let _ = SetWindowTextW(hwnd, w!(""));
                        sync_from_edit();
                    } else if with(|sp| sp.view.filter != Filter::All).unwrap_or(false) {
                        with(|sp| sp.set_filter(Filter::All));
                    } else {
                        close();
                    }
                    return LRESULT(0);
                }
                VK_LEFT if in_acts => {
                    with(|sp| sp.toggle_actions(false));
                    return LRESULT(0);
                }
                VK_RIGHT if !ctrl && !shift => {
                    let (_, a, b) = edit_text(hwnd);
                    if a == b && a as i32 == GetWindowTextLengthW(hwnd) {
                        if with(|sp| sp.view.selected.is_some()).unwrap_or(false) {
                            with(|sp| sp.toggle_actions(true));
                            return LRESULT(0);
                        }
                    }
                }
                _ if ctrl && (0x31..=0x34).contains(&vk.0) => {
                    let f = [Filter::Apps, Filter::Files, Filter::Actions, Filter::Clipboard][(vk.0 - 0x31) as usize];
                    with(|sp| sp.set_filter(f));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_K => {
                    with(|sp| sp.toggle_actions(sp.view.acts.is_none()));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_O => {
                    with(|sp| sp.activate(Some(Action::OpenWith)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_T => {
                    with(|sp| sp.activate(Some(Action::Terminal)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_W => {
                    with(|sp| sp.activate(Some(Action::CloseWindow)));
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_A => {
                    SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                    sync_from_edit();
                    return LRESULT(0);
                }
                _ if ctrl && vk == VK_C => {
                    let (_, a, b) = edit_text(hwnd);
                    if a == b {
                        // Nothing selected in the field: copy the selected result's path / value.
                        with(|sp| sp.activate(Some(Action::Copy)));
                        return LRESULT(0);
                    }
                }
                VK_BACK => {
                    let (text, a, b) = edit_text(hwnd);
                    // Backspace in an empty field removes the filter chip.
                    if text.is_empty() {
                        with(|sp| {
                            if sp.view.filter != Filter::All {
                                sp.set_filter(Filter::All);
                            }
                        });
                        return LRESULT(0);
                    }
                    if ctrl {
                        if a == b {
                            let t: Vec<u16> = text.encode_utf16().collect();
                            let st = word_start(&t, a as usize);
                            SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(st)), Some(LPARAM(a as isize)));
                        }
                        let empty = [0u16];
                        SendMessageW(hwnd, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
                        sync_from_edit();
                        return LRESULT(0);
                    }
                }
                _ => {}
            }
            if let Some(d) = moved {
                with(|sp| {
                    sp.view.move_sel(d);
                    sp.ensure_timer();
                    sp.refresh();
                });
                return LRESULT(0);
            }
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            queue_sync();
            return r;
        }
        // Return / Esc / Tab / Ctrl+A/K/O/T/W / Ctrl+Backspace would beep or insert a box.
        WM_CHAR if matches!(wp.0, 0x0D | 0x1B | 0x09 | 0x01 | 0x0B | 0x0F | 0x14 | 0x17 | 0x7F | 0x0A) => return LRESULT(0),
        WM_CHAR | WM_KEYUP | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            queue_sync();
            return r;
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            let on = msg == WM_SETFOCUS;
            with(|sp| {
                sp.view.focused = on;
                sp.refresh();
            });
            return r;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_fg = ST.with(|c| c.try_borrow().map(|g| g.as_ref().is_some_and(|s| s.fg == hwnd)).unwrap_or(true));
    if !is_fg {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_ACTIVATE => {
            if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                // A click elsewhere closes (also while busy: post it).
                if with(|sp| sp.begin_close()).is_none() {
                    let _ = PostMessageW(Some(hwnd), WM_SPOT_HIDE, WPARAM(1), LPARAM(0));
                }
            } else if let Some((_, _, edit)) = wins() {
                let _ = SetFocus(Some(edit));
            }
            return LRESULT(0);
        }
        WM_SETFOCUS => {
            if let Some((_, _, edit)) = wins() {
                let _ = SetFocus(Some(edit));
            }
            return LRESULT(0);
        }
        WM_COMMAND if ((wp.0 >> 16) & 0xFFFF) as u32 == EN_CHANGE => {
            queue_sync();
            return LRESULT(0);
        }
        WM_SPOT_SYNC => {
            sync_from_edit();
            return LRESULT(0);
        }
        WM_SPOT_RESULTS => {
            if with(|sp| sp.apply_results()).is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_SPOT_ICONS => {
            if with(|sp| sp.take_icons()).is_none() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
            return LRESULT(0);
        }
        WM_SPOT_HIDE => {
            with(|sp| sp.begin_close());
            return LRESULT(0);
        }
        WM_SPOT_LAUNCH => {
            // Out of the key handler, while our window still has the foreground: the app we
            // start (or the window we switch to) may take it over.
            if let Some((h, a)) = with(|sp| sp.launch.take()).flatten() {
                perform(&h, a);
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_ANIM => {
            match with(|sp| sp.frame()) {
                Some(FrameEnd::More) | None => {}
                Some(FrameEnd::Done) => {
                    let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                }
                Some(FrameEnd::Hide) => hide_now(),
            }
            return LRESULT(0);
        }
        WM_TIMER if wp.0 == TIMER_CARET => {
            with(|sp| {
                sp.view.caret_on = !sp.view.caret_on;
                // Only when a caret is drawn: the field has focus and no selection.
                let v = &sp.view;
                if v.focused && (v.text.is_empty() || v.sel.0 == v.sel.1) {
                    sp.refresh();
                }
            });
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let beam = with(|sp| {
                let (x, y) = ((p.x - sp.gx) as f32, (p.y - sp.gy) as f32);
                x >= sp.view.text_x() - sp.view.margin - 4.0 && x < sp.view.w && y >= 0.0 && y < sp.view.field_h()
            })
            .unwrap_or(false);
            SetCursor(LoadCursorW(None, if beam { IDC_IBEAM } else { IDC_ARROW }).ok());
            return LRESULT(1);
        }
        WM_MOUSEWHEEL => {
            let d = ((wp.0 >> 16) & 0xFFFF) as i16 as f32;
            with(|sp| {
                sp.view.scroll_by(-d / 120.0 * ROW_H * 1.5 * sp.view.s);
                sp.refresh();
            });
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            // A right-click on a result shows its actions (the context menu, macOS-style).
            let (_, y) = xy(lp);
            with(|sp| {
                if sp.view.acts.is_none() {
                    if let Some(r) = sp.view.row_at(y as f32) {
                        sp.view.selected = Some(r);
                        sp.toggle_actions(true);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = xy(lp);
            let (fx, fy) = (x as f32, y as f32);
            enum Hitp {
                None,
                Close,
                Chip,
                Caret(u32, bool),
                Word(u32),
            }
            let act = with(|sp| {
                let v = &sp.view;
                let m = v.margin;
                let inside = fx >= m && fx < m + v.w && fy >= m && fy < m + v.h;
                if !inside {
                    return Hitp::Close;
                }
                if fy < m + v.field_h() {
                    if v.filter != Filter::All && fx < v.text_x() - 4.0 && fx > m + TEXT_X * v.s {
                        return Hitp::Chip;
                    }
                    let i = v.index_at(fx);
                    return if msg == WM_LBUTTONDBLCLK { Hitp::Word(i) } else { Hitp::Caret(i, key_down(VK_SHIFT)) };
                }
                if let Some(r) = v.row_at(fy) {
                    sp.view.begin_glide();
                    match &mut sp.view.acts {
                        Some((_, _, i)) => *i = r,
                        None => sp.view.selected = Some(r),
                    }
                    sp.pressed = Some(r);
                    sp.refresh();
                }
                Hitp::None
            })
            .unwrap_or(Hitp::None);
            let edit = wins().map(|w| w.2).unwrap_or_default();
            match act {
                Hitp::Close => close(),
                // Clicking the chip removes the filter.
                Hitp::Chip => {
                    with(|sp| sp.set_filter(Filter::All));
                }
                Hitp::Caret(i, extend) => {
                    let anchor = if extend { with(|sp| if sp.view.caret == sp.view.sel.0 { sp.view.sel.1 } else { sp.view.sel.0 }).unwrap_or(i) } else { i };
                    with(|sp| sp.drag_anchor = Some(anchor));
                    SendMessageW(edit, EM_SETSEL, Some(WPARAM(anchor as usize)), Some(LPARAM(i as isize)));
                    SetCapture(hwnd);
                    sync_from_edit();
                    with(|sp| sp.view.caret = i);
                }
                Hitp::Word(i) => {
                    let (text, _, _) = edit_text(edit);
                    let t: Vec<u16> = text.encode_utf16().collect();
                    let got = t.len();
                    let a = if i as usize >= got { word_start(&t, got) } else { word_start(&t, (i as usize + 1).min(got)).min(i as usize) };
                    let b = word_end(&t, i as usize).max(a);
                    SendMessageW(edit, EM_SETSEL, Some(WPARAM(a)), Some(LPARAM(b as isize)));
                    sync_from_edit();
                }
                Hitp::None => {}
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let (x, y) = xy(lp);
            let edit = wins().map(|w| w.2).unwrap_or_default();
            let drag = with(|sp| {
                if let Some(anchor) = sp.drag_anchor {
                    return Some((anchor, sp.view.index_at(x as f32)));
                }
                // Hover selects, but only when the pointer itself moved (not the list under it).
                if (x, y) != sp.last_mouse {
                    sp.last_mouse = (x, y);
                    if let Some(r) = sp.view.row_at(y as f32) {
                        let cur = match &sp.view.acts {
                            Some((_, _, i)) => Some(*i),
                            None => sp.view.selected,
                        };
                        if cur != Some(r) {
                            sp.view.begin_glide();
                            match &mut sp.view.acts {
                                Some((_, _, i)) => *i = r,
                                None => sp.view.selected = Some(r),
                            }
                            sp.refresh();
                        }
                    }
                }
                None
            })
            .flatten();
            if let Some((a, i)) = drag {
                SendMessageW(edit, EM_SETSEL, Some(WPARAM(a as usize)), Some(LPARAM(i as isize)));
                sync_from_edit();
                with(|sp| sp.view.caret = i);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let (_, y) = xy(lp);
            let was_drag = with(|sp| sp.drag_anchor.take().is_some()).unwrap_or(false);
            if was_drag {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }
            with(|sp| {
                let p = sp.pressed.take();
                if p.is_some() && sp.view.row_at(y as f32) == p {
                    let a = if sp.view.acts.is_some() { None } else if key_down(VK_CONTROL) { Some(Action::Reveal) } else { Some(Action::Primary) };
                    sp.activate(a);
                }
            });
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

// ---------------------------------------------------------------- off-screen check

/// Open app windows for the render check (titles + exe names from a Toolhelp snapshot; no
/// handles are opened, no messages sent).
fn render_windows() -> Vec<WinEntry> {
    let mut procs = crate::system::sysinfo::ProcCache::default();
    crate::system::sysinfo::enum_app_windows()
        .into_iter()
        .map(|h| {
            let app = procs.name(crate::system::sysinfo::window_pid(h)).unwrap_or_default();
            let app = app.strip_suffix(".exe").unwrap_or(&app).to_string();
            WinEntry { hwnd: h.0 as isize, title: crate::system::sysinfo::window_title(h), app, icon: String::new() }
        })
        .collect()
}

/// `aroot --spotlight-render <dir> [query...]`: draw Spotlight (empty field, each query with
/// real results, a calculation; light and dark) into PNGs without any window, and the timings
/// into spotlight-render.txt. A query may start with `apps:`, `files:`, `actions:` or `clip:`
/// (a filter, like Ctrl+1…4) and end with ` #actions` (the selected result's action list).
pub fn render_png(dir: &std::path::Path, queries: &[String]) {
    let _ = std::fs::create_dir_all(dir);
    // Defaults, not Config::load(): that rewrites the running instance's config.ini.
    let cfg = crate::config::Config::default();
    let s = unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(hm, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        dx as f32 / 96.0
    };
    let mut report = Vec::new();
    let t = Instant::now();
    let cat = search::build_catalog();
    report.push(format!("catalog: {} apps, {} projects in {:.0} ms", cat.apps.len(), cat.projects.len(), t.elapsed().as_secs_f32() * 1000.0));
    let wins = render_windows();
    report.push(format!("open windows: {}", wins.len()));
    // Every glyph we draw must exist in the icon font (no tofu boxes).
    unsafe {
        let mut missing = Vec::new();
        if let Ok(g) = Gfx::new() {
            let mut coll = None;
            if g.dw.GetSystemFontCollection(&mut coll, false).is_ok() {
                if let Some(c) = coll {
                    let (mut idx, mut ok) = (0u32, BOOL(0));
                    if c.FindFamilyName(g.icon_font, &mut idx, &mut ok).is_ok() && ok.as_bool() {
                        if let Ok(font) = c.GetFontFamily(idx).and_then(|f| f.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)) {
                            let extra = [
                                ("Magnifier", '\u{E721}'),
                                ("Calculator", '\u{E8EF}'),
                                ("Globe", '\u{E774}'),
                                ("Convert", '\u{E8AB}'),
                                ("Developer", '\u{E943}'),
                                ("Terminal", '\u{E756}'),
                                ("Clipboard", '\u{E8C8}'),
                                ("Image", '\u{E91B}'),
                                ("Window", '\u{E737}'),
                                ("Admin", '\u{E7EF}'),
                                ("Folder", '\u{E838}'),
                                ("Open", '\u{E8A7}'),
                                ("Close", '\u{E711}'),
                                ("OpenWith", '\u{E7AC}'),
                                ("Properties", '\u{E946}'),
                                ("Vault", '\u{E8F1}'),
                                ("Run", '\u{E768}'),
                                ("Paste", '\u{E77F}'),
                            ];
                            for (n, ch) in search::glyphs().into_iter().chain(extra) {
                                if !font.HasCharacter(ch as u32).map(|b| b.as_bool()).unwrap_or(false) {
                                    missing.push(format!("{n} U+{:04X}", ch as u32));
                                }
                            }
                        }
                    }
                }
            }
        }
        report.push(format!("glyphs missing from the icon font: {}", if missing.is_empty() { "none".into() } else { missing.join(", ") }));
    }
    // Is the default shortcut free? (held for an instant on this thread, then released)
    unsafe {
        let free = RegisterHotKey(None, HOTKEY_ID, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok();
        if free {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
        report.push(format!("hotkey ctrl+space: {}", if free { "free" } else { "taken by another app" }));
    }
    // (file name, field text, filter, show actions)
    let mut runs: Vec<(String, String, Filter, bool)> = vec![("empty".into(), String::new(), Filter::All, false)];
    for (i, q) in queries.iter().enumerate() {
        let mut q = q.clone();
        let acts = q.ends_with(" #actions");
        if acts {
            q.truncate(q.len() - " #actions".len());
        }
        let mut filter = Filter::All;
        for (p, f) in [("apps:", Filter::Apps), ("files:", Filter::Files), ("actions:", Filter::Actions), ("clip:", Filter::Clipboard)] {
            if let Some(rest) = q.strip_prefix(p) {
                filter = f;
                q = rest.to_string();
            }
        }
        runs.push((format!("q{:02}", i + 1), q, filter, acts));
    }
    let mut sections_for = HashMap::new();
    for (name, q, f, _) in &runs {
        if q.is_empty() && *f == Filter::All {
            continue;
        }
        let (secs, line) = search::search_now(q, *f, &cat, &wins);
        report.push(format!("{name}: {line}"));
        sections_for.insert(name.clone(), secs);
    }
    for dark in [false, true] {
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let Ok(mut v) = View::new(pal, s) else {
            report.push("render: Direct2D unavailable".into());
            break;
        };
        for (name, q, f, acts) in &runs {
            v.text = q.clone();
            v.filter = *f;
            let n = v.text.encode_utf16().count() as u32;
            v.sel = (n, n);
            v.caret = n;
            v.caret_on = true;
            v.scroll = 0.0;
            v.acts = None;
            v.set_sections(match sections_for.get(name) {
                Some(secs) => secs.iter().map(|sec| Section { title: sec.title.clone(), hits: sec.hits.clone() }).collect(),
                None => Vec::new(),
            });
            v.selected = v.first_hit();
            if *acts {
                if let Some(h) = v.selected.and_then(|i| v.hit(i).cloned()) {
                    let rows = actions(&h);
                    v.acts = Some((h, rows, 0));
                }
            }
            let max_list = (MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s;
            v.h = v.target_h(max_list);
            let m = v.margin;
            let _ = v.surf.resize((v.w + 2.0 * m) as i32, (v.h + 2.0 * m).ceil() as i32);
            // Icons, synchronously (the window loads them on worker threads).
            let rt: ID2D1RenderTarget = (*v.surf.rt).clone();
            let px = v.icon_px();
            let srcs: Vec<String> = v
                .rows
                .iter()
                .filter_map(|r| match &r.line {
                    Line::Hit(Hit { icon: Icon::Shell(src), .. }) => Some(src.clone()),
                    _ => None,
                })
                .collect();
            for src in srcs {
                if !v.bitmaps.contains_key(&src) {
                    let b = icons::load(&src, px).and_then(|p| icons::to_bitmap(&rt, &p));
                    v.bitmaps.insert(src, b);
                }
            }
            v.fit_scroll();
            let theme = if dark { "dark" } else { "light" };
            v.render(1.0, true);
            let path = dir.join(format!("spotlight-{name}-{theme}.png"));
            match v.surf.save_png(&path) {
                Ok(()) => report.push(format!("wrote {} ({q:?} {f:?}{})", path.display(), if *acts { " + actions" } else { "" })),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
    }
    let text = report.join("\n");
    let _ = std::fs::write(dir.join("spotlight-render.txt"), text);
}
