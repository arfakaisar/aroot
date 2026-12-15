//! Window style (ADR-021): other apps' windows look closer to macOS through the attributes DWM
//! offers for every top-level window: rounded corners, neutral title bars that follow light/dark
//! (never the accent), a hairline border and, if chosen, a Mica or Acrylic backdrop.
//!
//! Safety (ADR-021, [Game and Anti-cheat Safety]): only `DwmSetWindowAttribute` /
//! `DwmGetWindowAttribute` on a window handle. No process is opened for it, nothing is injected,
//! nothing polls: a pass runs on the dock's existing window-list events, on the light/dark
//! broadcast and when the setting changes. Windows of listed games, of the process that was in
//! front when game mode began, full-screen windows and engine / console windows are never touched;
//! in game mode no pass runs at all.
//!
//! Every value we set is recorded per window with what to put back (the window's own value where
//! DWM lets it be read: dark mode, corners, backdrop; DWM's default for the colours). Off, Quit,
//! the panic / crash handlers and `--restore-window-style` put back only what we set. The record
//! is also kept in `window-style.txt`, so a session that died without cleaning up is undone at
//! the next start.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{Config, WinBackdrop, WinBorder};
use crate::system::sysinfo;
use crate::util::log;

// ---------------------------------------------------------------- DWM attributes and values

/// DWMWA_USE_IMMERSIVE_DARK_MODE (BOOL). Readable.
pub const ATTR_DARK: u32 = 20;
/// DWMWA_WINDOW_CORNER_PREFERENCE. Readable.
pub const ATTR_CORNER: u32 = 33;
/// DWMWA_BORDER_COLOR (COLORREF). Write-only.
pub const ATTR_BORDER: u32 = 34;
/// DWMWA_CAPTION_COLOR (COLORREF). Write-only.
pub const ATTR_CAPTION: u32 = 35;
/// DWMWA_TEXT_COLOR (COLORREF). Write-only.
pub const ATTR_TEXT: u32 = 36;
/// DWMWA_SYSTEMBACKDROP_TYPE. Readable.
pub const ATTR_BACKDROP: u32 = 38;

/// DWMWCP_DEFAULT / DWMWCP_DONOTROUND / DWMWCP_ROUND / DWMWCP_ROUNDSMALL.
pub const CORNER_DEFAULT: u32 = 0;
pub const CORNER_ROUND: u32 = 2;
pub const CORNER_ROUNDSMALL: u32 = 3;
/// DWMWA_COLOR_DEFAULT: DWM draws its own colour.
pub const COLOR_DEFAULT: u32 = 0xFFFF_FFFF;
/// DWMWA_COLOR_NONE: no border at all.
pub const COLOR_NONE: u32 = 0xFFFF_FFFE;
/// DWMSBT_AUTO / DWMSBT_NONE / DWMSBT_MAINWINDOW (Mica) / DWMSBT_TRANSIENTWINDOW (Acrylic) /
/// DWMSBT_TABBEDWINDOW (Mica Alt).
pub const SBT_AUTO: u32 = 0;
pub const SBT_MICA: u32 = 2;
pub const SBT_ACRYLIC: u32 = 3;
pub const SBT_TABBED: u32 = 4;

/// macOS-like neutrals (0xRRGGBB). Light title bar and its text; dark title bar (Windows' own
/// dark caption, so it meets the dark content of most apps) and its text.
pub const CAPTION_LIGHT: u32 = 0xF6F6F6;
pub const TEXT_LIGHT: u32 = 0x1D1D1F;
pub const CAPTION_DARK: u32 = 0x202020;
pub const TEXT_DARK: u32 = 0xE5E5E7;
/// The hairline around a macOS window: a soft grey edge on light windows, a faint light edge on
/// dark ones.
pub const HAIRLINE_LIGHT: u32 = 0xC6C6C8;
pub const HAIRLINE_DARK: u32 = 0x4A4A4D;

/// 0xRRGGBB -> COLORREF (0x00BBGGRR).
pub const fn colorref(rgb: u32) -> u32 {
    ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
}

/// Attributes DWM hands back with `DwmGetWindowAttribute` (the colours are write-only).
fn readable(attr: u32) -> bool {
    matches!(attr, ATTR_DARK | ATTR_CORNER | ATTR_BACKDROP)
}

/// What a window has when nobody set the attribute (put back where the value can't be read).
pub fn default_of(attr: u32) -> u32 {
    match attr {
        ATTR_DARK => 0,
        ATTR_CORNER => CORNER_DEFAULT,
        ATTR_BACKDROP => SBT_AUTO,
        _ => COLOR_DEFAULT,
    }
}

// ---------------------------------------------------------------- what to set

/// The choices in Settings > Appearance > Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub corners: bool,
    pub titlebars: bool,
    pub border: WinBorder,
    pub backdrop: WinBackdrop,
}

impl Style {
    /// None = Window style is off.
    pub fn from_config(cfg: &Config) -> Option<Style> {
        cfg.window_style.then_some(Style { corners: cfg.window_corners, titlebars: cfg.window_titlebars, border: cfg.window_border, backdrop: cfg.window_backdrop })
    }

    /// Changes whenever anything that decides the values changes (a window styled under another
    /// generation is styled again).
    fn generation(&self, dark: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self, dark).hash(&mut h);
        h.finish() | 1
    }
}

/// The window's own values of the readable attributes (None = could not be read).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Had {
    pub corner: Option<u32>,
    pub backdrop: Option<u32>,
}

/// The values for one window, in the order they are set. Attributes not listed are not ours
/// (left alone, or put back if we set them before).
/// - An app's own backdrop (Mica, Acrylic, Mica Alt) is kept, and so is a small-round corner it
///   asked for.
/// - Where a backdrop shows (ours or the app's), the title bar gets no solid colour: only the
///   light/dark flag, so the material shows through it.
pub fn plan(s: &Style, dark: bool, had: Had) -> Vec<(u32, u32)> {
    let mut v = Vec::new();
    let own_backdrop = matches!(had.backdrop, Some(b) if b == SBT_MICA || b == SBT_ACRYLIC || b == SBT_TABBED);
    let backdrop = match s.backdrop {
        WinBackdrop::Off => None,
        WinBackdrop::Mica => Some(SBT_MICA),
        WinBackdrop::Acrylic => Some(SBT_ACRYLIC),
    }
    .filter(|_| !own_backdrop && !matches!(had.backdrop, Some(1)));
    if s.titlebars {
        v.push((ATTR_DARK, dark as u32));
    }
    if let Some(b) = backdrop {
        v.push((ATTR_BACKDROP, b));
    }
    if s.corners && had.corner != Some(CORNER_ROUNDSMALL) {
        v.push((ATTR_CORNER, CORNER_ROUND));
    }
    match s.border {
        WinBorder::Hairline => v.push((ATTR_BORDER, colorref(if dark { HAIRLINE_DARK } else { HAIRLINE_LIGHT }))),
        WinBorder::None => v.push((ATTR_BORDER, COLOR_NONE)),
        WinBorder::Default => {}
    }
    if s.titlebars && backdrop.is_none() && !own_backdrop {
        let (cap, text) = if dark { (CAPTION_DARK, TEXT_DARK) } else { (CAPTION_LIGHT, TEXT_LIGHT) };
        v.push((ATTR_CAPTION, colorref(cap)));
        v.push((ATTR_TEXT, colorref(text)));
    }
    v
}

// ---------------------------------------------------------------- which windows

/// Window classes never styled: game engines (an unlisted game in a window) and console hosts
/// (conhost accepts the values and puts its own back at once).
const SKIP_CLASSES: [&str; 12] = [
    "ConsoleWindowClass",
    "PseudoConsoleWindow",
    "UnrealWindow",
    "UnityWndClass",
    "SDL_app",
    "GLFW30",
    "Valve001",
    "CryENGINE",
    "LaunchUnrealUWindowsClient",
    "OgreD3D11Wnd",
    "RiotWindowClass",
    "WINDOWSCLIENT",
];

/// The rule behind `eligible`, on plain values: a framed window (caption or sizing border) of
/// a class we may touch, that doesn't fill its monitor.
pub fn eligible_by(class: &str, style: u32, covers_monitor: bool) -> bool {
    let framed = style & WS_CAPTION.0 == WS_CAPTION.0 || style & WS_THICKFRAME.0 != 0;
    framed && !covers_monitor && !SKIP_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(class))
}

/// The window fills its whole monitor (borderless full screen, an exclusive game). A maximized
/// window with a caption doesn't count: it only overhangs by its borders.
fn covers_monitor(h: HWND, style: u32) -> bool {
    unsafe {
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return true;
        }
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return true;
        }
        if IsZoomed(h).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

/// May this (already listed: visible, not a tool window, not ours) window be styled?
pub fn eligible(h: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
    eligible_by(&sysinfo::class_name(h), style, covers_monitor(h, style))
}

/// Windows' app mode is dark (what apps' content follows; `AppsUseLightTheme` = 0).
pub fn apps_dark() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut v: u32 = 1;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut v as *mut _ as *mut _),
            Some(&mut size),
        ) == ERROR_SUCCESS
            && v == 0
    }
}

// ---------------------------------------------------------------- DWM calls

pub fn get(h: HWND, attr: u32) -> Option<u32> {
    let mut v = 0u32;
    unsafe { DwmGetWindowAttribute(h, DWMWINDOWATTRIBUTE(attr as i32), &mut v as *mut _ as *mut _, 4) }.ok().map(|_| v)
}

pub fn set(h: HWND, attr: u32, v: u32) -> bool {
    unsafe { DwmSetWindowAttribute(h, DWMWINDOWATTRIBUTE(attr as i32), &v as *const _ as *const _, 4) }.is_ok()
}

/// The handle still names the same window: it exists and belongs to the same process.
fn same_window(hwnd: isize, pid: u32) -> bool {
    let h = HWND(hwnd as *mut _);
    let alive = unsafe { IsWindow(Some(h)).as_bool() };
    alive && sysinfo::window_pid(h) == pid
}

// ---------------------------------------------------------------- records

/// One attribute we set: our value and what goes back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Change {
    pub attr: u32,
    pub ours: u32,
    pub back: u32,
}

/// A window we looked at, the generation it was styled for, and what we changed on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Rec {
    pub hwnd: isize,
    pub pid: u32,
    /// Exe name, lowercase.
    pub name: String,
    gen: u64,
    pub changes: Vec<Change>,
}

pub struct State {
    recs: Vec<Rec>,
    /// Processes never touched again this session: (pid, lowercase exe name) of what was in
    /// front when game mode began.
    never: Vec<(u32, String)>,
    /// Where the record is kept (None: not kept, tests).
    file: Option<PathBuf>,
    /// What the file holds now (written only when it changes).
    written: String,
}

impl State {
    pub const fn new() -> State {
        State { recs: Vec::new(), never: Vec::new(), file: None, written: String::new() }
    }

    #[cfg(aroot_dev)]
    pub fn records(&self) -> &[Rec] {
        &self.recs
    }

    /// Style one window for `gen`. A window already styled for this generation costs nothing.
    pub fn apply(&mut self, h: HWND, pid: u32, name: &str, style: &Style, dark: bool) {
        let gen = style.generation(dark);
        let key = h.0 as isize;
        let i = match self.recs.iter().position(|r| r.hwnd == key && r.pid == pid) {
            Some(i) => i,
            None => {
                self.recs.push(Rec { hwnd: key, pid, name: name.to_string(), gen: 0, changes: Vec::new() });
                self.recs.len() - 1
            }
        };
        let rec = &mut self.recs[i];
        if rec.gen == gen {
            return;
        }
        // The window's own values: what we would put back. An app that changed one of ours in
        // the meantime made a new choice of its own: that one goes back.
        for c in rec.changes.iter_mut().filter(|c| readable(c.attr)) {
            if let Some(cur) = get(h, c.attr) {
                if cur != c.ours {
                    c.back = cur;
                }
            }
        }
        let own = |rec: &Rec, attr: u32| rec.changes.iter().find(|c| c.attr == attr).map(|c| c.back).or_else(|| get(h, attr));
        let had = Had { corner: own(rec, ATTR_CORNER), backdrop: own(rec, ATTR_BACKDROP) };
        let want = plan(style, dark, had);
        // Ours that are no longer wanted go back first.
        rec.changes.retain(|c| {
            if want.iter().any(|(a, _)| *a == c.attr) {
                return true;
            }
            set(h, c.attr, c.back);
            false
        });
        for (attr, v) in want {
            if let Some(c) = rec.changes.iter_mut().find(|c| c.attr == attr) {
                if c.ours != v && set(h, attr, v) {
                    c.ours = v;
                }
                continue;
            }
            let cur = if readable(attr) { get(h, attr) } else { None };
            if cur == Some(v) {
                // Already so: nothing of ours to put back later.
                continue;
            }
            // Elevated windows refuse (UIPI): nothing recorded, nothing to undo.
            if set(h, attr, v) {
                rec.changes.push(Change { attr, ours: v, back: cur.unwrap_or_else(|| default_of(attr)) });
            }
        }
        rec.gen = gen;
    }

    /// Put back everything we set on one record's window (if it is still that window).
    fn revert_rec(r: &Rec) {
        if !same_window(r.hwnd, r.pid) {
            return;
        }
        let h = HWND(r.hwnd as *mut _);
        for c in r.changes.iter().rev() {
            set(h, c.attr, c.back);
        }
    }

    /// Put back everything we set (Off, Quit, crash) and forget it.
    pub fn revert_all(&mut self) -> usize {
        let n = self.recs.iter().filter(|r| !r.changes.is_empty()).count();
        for r in &self.recs {
            Self::revert_rec(r);
        }
        self.recs.clear();
        self.persist();
        n
    }

    /// Forget windows that are gone (closed, or the handle now names another process's window).
    fn prune(&mut self) {
        self.recs.retain(|r| same_window(r.hwnd, r.pid));
    }

    /// Never touch `pid` again (what was in front when game mode began): its records are dropped
    /// without putting anything back (that would touch it).
    pub fn never_touch(&mut self, pid: u32, name: &str) {
        self.recs.retain(|r| r.pid != pid);
        if !self.never.iter().any(|(p, n)| *p == pid && n == name) {
            self.never.push((pid, name.to_string()));
        }
        self.persist();
    }

    /// Drop (without putting anything back) the records of processes `protect` names: a game
    /// added to the list after its window was styled is never touched again.
    pub fn forget(&mut self, protect: &dyn Fn(&str) -> bool) {
        let n = self.recs.len();
        self.recs.retain(|r| !protect(&r.name));
        if self.recs.len() != n {
            self.persist();
        }
    }

    fn barred(&mut self, pid: u32, name: &str) -> bool {
        // A pid reused by another exe frees the entry.
        self.never.retain(|(p, n)| *p != pid || n.is_empty() || n == name);
        self.never.iter().any(|(p, _)| *p == pid)
    }

    /// One pass over the listed windows: `(window, pid, lowercase exe name)`, already filtered for
    /// listed games by the caller.
    pub fn apply_all(&mut self, style: &Style, dark: bool, wins: &[(HWND, u32, String)]) {
        self.prune();
        for (h, pid, name) in wins {
            if self.barred(*pid, name) || !eligible(*h) {
                continue;
            }
            self.apply(*h, *pid, name, style, dark);
        }
        self.persist();
    }

    /// The record as text: `hwnd pid attr=back,... name` per window that has changes.
    pub fn render(&self) -> String {
        let mut s = String::new();
        for r in self.recs.iter().filter(|r| !r.changes.is_empty()) {
            let ch: Vec<String> = r.changes.iter().map(|c| format!("{}={}", c.attr, c.back)).collect();
            s.push_str(&format!("{} {} {} {}\n", r.hwnd, r.pid, ch.join(","), r.name));
        }
        s
    }

    fn persist(&mut self) {
        let Some(file) = self.file.clone() else { return };
        let text = self.render();
        if text == self.written {
            return;
        }
        let ok = if text.is_empty() {
            let r = std::fs::remove_file(&file);
            r.is_ok() || r.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        } else {
            crate::config::write_atomic(&file, text.as_bytes()).is_ok()
        };
        if ok {
            self.written = text;
        }
    }
}

/// Records from the file's text (lines that don't parse are skipped).
pub fn parse_records(text: &str) -> Vec<Rec> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut it = line.splitn(4, ' ');
        let (Some(h), Some(p), Some(ch), Some(name)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
        let (Ok(hwnd), Ok(pid)) = (h.parse::<isize>(), p.parse::<u32>()) else { continue };
        let changes: Option<Vec<Change>> = ch
            .split(',')
            .map(|kv| {
                let (a, b) = kv.split_once('=')?;
                let (attr, back) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
                matches!(attr, ATTR_DARK | ATTR_CORNER | ATTR_BORDER | ATTR_CAPTION | ATTR_TEXT | ATTR_BACKDROP).then_some(Change { attr, ours: back, back })
            })
            .collect();
        if let Some(changes) = changes.filter(|c| !c.is_empty()) {
            if hwnd != 0 && !name.is_empty() {
                out.push(Rec { hwnd, pid, name: name.to_string(), gen: 0, changes });
            }
        }
    }
    out
}

/// Undo what a session that ended without cleaning up left behind (the record file), then
/// delete the file. Only windows that are still the same window of the same exe, not of a
/// process `protect` names, and not filling a monitor are touched. Returns how many windows.
pub fn recover_file(file: &Path, protect: &dyn Fn(&str) -> bool) -> usize {
    let Ok(text) = std::fs::read_to_string(file) else { return 0 };
    let recs = parse_records(&text);
    let mut names = std::collections::HashMap::new();
    sysinfo::each_process(|pid, _, name| {
        names.insert(pid, name.to_lowercase());
    });
    let mut n = 0;
    for r in &recs {
        let same_exe = names.get(&r.pid).is_some_and(|x| *x == r.name);
        if same_exe && !protect(&r.name) && same_window(r.hwnd, r.pid) && eligible(HWND(r.hwnd as *mut _)) {
            State::revert_rec(r);
            n += 1;
        }
    }
    let _ = std::fs::remove_file(file);
    n
}

// ---------------------------------------------------------------- the app's state

static STATE: Mutex<State> = Mutex::new(State::new());

pub fn record_file() -> PathBuf {
    crate::config::dir().join("window-style.txt")
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.file.is_none() {
        g.file = Some(record_file());
    }
    f(&mut g)
}

/// Startup / `--restore-window-style`: undo a previous session's leftovers.
pub fn recover(protect: &dyn Fn(&str) -> bool) {
    let file = record_file();
    if file.exists() {
        let n = recover_file(&file, protect);
        log(&format!("window style: put back {n} window(s) a previous session had styled"));
    }
}

/// A pass over the dock's windows (UI thread).
pub fn apply_all(style: &Style, dark: bool, wins: &[(HWND, u32, String)]) {
    with(|s| s.apply_all(style, dark, wins));
}

pub fn revert_all() {
    let n = with(|s| s.revert_all());
    if n > 0 {
        log(&format!("window style: put back {n} window(s)"));
    }
}

pub fn never_touch(pid: u32, name: &str) {
    with(|s| s.never_touch(pid, name));
}

pub fn forget(protect: &dyn Fn(&str) -> bool) {
    with(|s| s.forget(protect));
}

/// The value Window style keeps for `attr` on `h` (DWM's default colour when it set none): what
/// the traffic lights' title bar plate (ADR-024) puts back (caption, caption text) when it goes.
pub fn value_of(h: HWND, attr: u32) -> u32 {
    let key = h.0 as isize;
    with(|s| s.recs.iter().find(|r| r.hwnd == key).and_then(|r| r.changes.iter().find(|c| c.attr == attr).map(|c| c.ours))).unwrap_or(COLOR_DEFAULT)
}

/// Panic / crash: put back what we set if the record is free right now (never waits: the
/// crashing thread may hold it). Otherwise the file is undone at the next start.
pub fn emergency_revert() {
    if let Ok(mut g) = STATE.try_lock() {
        g.revert_all();
    }
}

// ---------------------------------------------------------------- dev check

/// `aroot --winstyle-test [dir]`: styles a hidden window of a helper process (never shown, never
/// any window of someone else), reads the values back and writes winstyle-test.txt.
#[cfg(aroot_dev)]
pub fn self_test(dir: &Path) -> String {
    use std::io::BufRead;
    use std::process::{Command, Stdio};
    let mut out = Vec::new();
    let mut fails = 0;
    let mut check = |ok: bool, what: String, out: &mut Vec<String>| {
        if !ok {
            fails += 1;
        }
        out.push(format!("{} {what}", if ok { "PASS" } else { "FAIL" }));
    };
    let _ = std::fs::create_dir_all(dir);
    let Ok(exe) = std::env::current_exe() else { return "FAIL no exe path".into() };
    let mut child = match Command::new(exe).arg("--winstyle-helper").stdin(Stdio::null()).stdout(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => return format!("FAIL cannot start the helper: {e}"),
    };
    let mut line = String::new();
    if let Some(o) = child.stdout.take() {
        let _ = std::io::BufReader::new(o).read_line(&mut line);
    }
    let hwnd = line.trim().parse::<isize>().unwrap_or(0);
    let h = HWND(hwnd as *mut _);
    let pid = child.id();
    // The helper is this exe: its name as the Toolhelp snapshot gives it.
    let me = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())).unwrap_or_default();
    out.push(format!("helper pid {pid}, window {hwnd:#x}, class {}", sysinfo::class_name(h)));
    check(hwnd != 0 && sysinfo::window_pid(h) == pid, "the test window belongs to the helper process".into(), &mut out);
    check(unsafe { !IsWindowVisible(h).as_bool() }, "the test window is hidden (never on screen)".into(), &mut out);
    let style = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
    check(eligible_by(&sysinfo::class_name(h), style, false), "a captioned window of an ordinary class is eligible".into(), &mut out);
    let read = |h: HWND| format!("dark={:?} corner={:?} backdrop={:?}", get(h, ATTR_DARK), get(h, ATTR_CORNER), get(h, ATTR_BACKDROP));
    let initial = (get(h, ATTR_DARK), get(h, ATTR_CORNER), get(h, ATTR_BACKDROP));
    out.push(format!("initial: {}", read(h)));

    let mut st = State::new();
    let all = Style { corners: true, titlebars: true, border: WinBorder::Hairline, backdrop: WinBackdrop::Mica };
    for dark in [false, true] {
        st.apply(h, pid, &me, &all, dark);
        let rec = st.records().first().cloned();
        out.push(format!("apply all (dark={dark}): {} | set {:?}", read(h), rec.as_ref().map(|r| r.changes.iter().map(|c| (c.attr, format!("{:#x}", c.ours))).collect::<Vec<_>>())));
        check(get(h, ATTR_DARK) == Some(dark as u32), format!("dark mode flag reads back {}", dark as u32), &mut out);
        check(get(h, ATTR_CORNER) == Some(CORNER_ROUND), "corner reads back DWMWCP_ROUND (2)".into(), &mut out);
        check(get(h, ATTR_BACKDROP) == Some(SBT_MICA), "backdrop reads back DWMSBT_MAINWINDOW (2)".into(), &mut out);
        let border = rec.as_ref().and_then(|r| r.changes.iter().find(|c| c.attr == ATTR_BORDER)).map(|c| c.ours);
        check(border == Some(colorref(if dark { HAIRLINE_DARK } else { HAIRLINE_LIGHT })), "hairline border set (write-only, recorded)".into(), &mut out);
        check(rec.as_ref().is_some_and(|r| !r.changes.iter().any(|c| c.attr == ATTR_CAPTION)), "no solid caption colour over a backdrop".into(), &mut out);
    }
    let plain = Style { backdrop: WinBackdrop::Off, border: WinBorder::None, ..all };
    st.apply(h, pid, &me, &plain, false);
    let rec = st.records().first().cloned().unwrap_or(Rec { hwnd, pid, name: String::new(), gen: 0, changes: Vec::new() });
    out.push(format!("backdrop off, border none (light): {} | set {:?}", read(h), rec.changes.iter().map(|c| (c.attr, format!("{:#x}", c.ours))).collect::<Vec<_>>()));
    check(get(h, ATTR_BACKDROP) == initial.2, "backdrop put back when it is no longer wanted".into(), &mut out);
    check(rec.changes.iter().any(|c| c.attr == ATTR_CAPTION && c.ours == colorref(CAPTION_LIGHT)), "light caption colour 0xF6F6F6 set".into(), &mut out);
    check(rec.changes.iter().any(|c| c.attr == ATTR_TEXT && c.ours == colorref(TEXT_LIGHT)), "light caption text 0x1D1D1F set".into(), &mut out);
    check(rec.changes.iter().any(|c| c.attr == ATTR_BORDER && c.ours == COLOR_NONE), "border DWMWA_COLOR_NONE set".into(), &mut out);
    // The app changes one of ours: its choice is what goes back.
    set(h, ATTR_DARK, 1);
    st.apply(h, pid, &me, &plain, true);
    st.apply(h, pid, &me, &plain, false);
    let back = st.records().first().and_then(|r| r.changes.iter().find(|c| c.attr == ATTR_DARK)).map(|c| c.back);
    check(back == Some(1), format!("an app's own later choice becomes the value put back ({back:?})"), &mut out);
    set(h, ATTR_DARK, initial.0.unwrap_or(0));
    st.recs[0].changes.retain(|c| c.attr != ATTR_DARK);
    st.recs[0].gen = 0;
    st.apply(h, pid, &me, &plain, false);

    // Crash: the record file brings everything back at the next start.
    let file = dir.join("winstyle-test-record.txt");
    st.file = Some(file.clone());
    st.persist();
    check(file.exists(), "the record file is written".into(), &mut out);
    let parsed = parse_records(&std::fs::read_to_string(&file).unwrap_or_default());
    check(parsed.len() == 1 && parsed[0].changes.len() == st.recs[0].changes.len(), "the record file reads back".into(), &mut out);
    let n = recover_file(&file, &|n| n == "game.exe");
    out.push(format!("after recover_file ({n} window): {}", read(h)));
    check(n == 1 && (get(h, ATTR_DARK), get(h, ATTR_CORNER), get(h, ATTR_BACKDROP)) == initial, "recovery puts the window back as it was".into(), &mut out);
    check(!file.exists(), "the record file is gone after recovery".into(), &mut out);

    // An app's own backdrop is kept; its title bar gets no solid colour.
    let mut st = State::new();
    set(h, ATTR_BACKDROP, SBT_TABBED);
    st.apply(h, pid, &me, &all, false);
    check(get(h, ATTR_BACKDROP) == Some(SBT_TABBED), "an app's own backdrop (Mica Alt) is kept".into(), &mut out);
    check(st.records().first().is_some_and(|r| !r.changes.iter().any(|c| c.attr == ATTR_CAPTION || c.attr == ATTR_BACKDROP)), "no caption colour over the app's own backdrop".into(), &mut out);
    st.revert_all();
    check(get(h, ATTR_BACKDROP) == Some(SBT_TABBED) && get(h, ATTR_CORNER) == initial.1, "Off puts back only ours".into(), &mut out);
    set(h, ATTR_BACKDROP, initial.2.unwrap_or(SBT_AUTO));

    // A game: barred, nothing set.
    let mut st = State::new();
    st.never_touch(pid, &me);
    st.apply_all(&all, false, &[(h, pid, me.clone())]);
    check(st.records().is_empty(), "a process barred at game-mode entry is never styled".into(), &mut out);

    let _ = child.kill();
    let _ = child.wait();
    out.push(format!("{} failure(s)", fails));
    let text = out.join("\n");
    let _ = std::fs::write(dir.join("winstyle-test.txt"), &text);
    text
}

/// `aroot --winstyle-helper` (only started by `--winstyle-test`): a hidden captioned window,
/// never shown; prints its handle and pumps messages for at most 30 s.
#[cfg(aroot_dev)]
pub fn helper() {
    use std::io::Write;
    use windows::core::w;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    unsafe extern "system" fn proc_(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(h, m, w, l)
    }
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSEXW { cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32, lpfnWndProc: Some(proc_), hInstance: hinst.into(), lpszClassName: w!("aroot.winstyle.test"), ..Default::default() };
        RegisterClassExW(&wc);
        // WS_OVERLAPPEDWINDOW without WS_VISIBLE, far off-screen: never shown.
        let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("aroot.winstyle.test"), w!("winstyle test"), WS_OVERLAPPEDWINDOW, -32000, -32000, 400, 300, None, None, Some(hinst.into()), None).unwrap_or_default();
        let mut o = std::io::stdout();
        let _ = writeln!(o, "{}", h.0 as isize);
        let _ = o.flush();
        SetTimer(None, 1, 30_000, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.message == WM_TIMER {
                break;
            }
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(corners: bool, titlebars: bool, border: WinBorder, backdrop: WinBackdrop) -> Style {
        Style { corners, titlebars, border, backdrop }
    }

    #[test]
    fn colours_are_neutral_and_colorref_ordered() {
        assert_eq!(colorref(0x1D1D1F), 0x001F_1D1D);
        assert_eq!(colorref(0x123456), 0x0056_3412);
        // Neutral greys (no accent, no tint beyond a hair of blue like macOS' label colour).
        for c in [CAPTION_LIGHT, TEXT_LIGHT, CAPTION_DARK, TEXT_DARK, HAIRLINE_LIGHT, HAIRLINE_DARK] {
            let (r, g, b) = ((c >> 16) & 0xFF, (c >> 8) & 0xFF, c & 0xFF);
            assert!(r.abs_diff(b) <= 3 && r.abs_diff(g) <= 3, "{c:06x} is not neutral");
        }
        // Text stays readable on its title bar.
        let lum = |c: u32| ((c >> 16) & 0xFF) as i32;
        assert!(lum(CAPTION_LIGHT) - lum(TEXT_LIGHT) > 180);
        assert!(lum(TEXT_DARK) - lum(CAPTION_DARK) > 180);
        // The hairline is visible against its own title bar but softer than the text.
        assert!(lum(CAPTION_LIGHT) > lum(HAIRLINE_LIGHT) && lum(HAIRLINE_LIGHT) > lum(TEXT_LIGHT));
        assert!(lum(HAIRLINE_DARK) > lum(CAPTION_DARK) && lum(HAIRLINE_DARK) < lum(TEXT_DARK));
    }

    #[test]
    fn plan_light_dark_and_order() {
        let s = st(true, true, WinBorder::Hairline, WinBackdrop::Off);
        assert_eq!(
            plan(&s, false, Had::default()),
            vec![(ATTR_DARK, 0), (ATTR_CORNER, CORNER_ROUND), (ATTR_BORDER, colorref(HAIRLINE_LIGHT)), (ATTR_CAPTION, colorref(CAPTION_LIGHT)), (ATTR_TEXT, colorref(TEXT_LIGHT))]
        );
        assert_eq!(
            plan(&s, true, Had::default()),
            vec![(ATTR_DARK, 1), (ATTR_CORNER, CORNER_ROUND), (ATTR_BORDER, colorref(HAIRLINE_DARK)), (ATTR_CAPTION, colorref(CAPTION_DARK)), (ATTR_TEXT, colorref(TEXT_DARK))]
        );
    }

    #[test]
    fn plan_respects_choices_and_the_apps_own() {
        // Nothing chosen: nothing set.
        assert!(plan(&st(false, false, WinBorder::Default, WinBackdrop::Off), true, Had::default()).is_empty());
        // Border none.
        assert_eq!(plan(&st(false, false, WinBorder::None, WinBackdrop::Off), true, Had::default()), vec![(ATTR_BORDER, COLOR_NONE)]);
        // A backdrop: no solid caption colour, only the dark flag.
        let p = plan(&st(false, true, WinBorder::Default, WinBackdrop::Acrylic), false, Had { corner: Some(0), backdrop: Some(SBT_AUTO) });
        assert_eq!(p, vec![(ATTR_DARK, 0), (ATTR_BACKDROP, SBT_ACRYLIC)]);
        // The app's own Mica / Mica Alt / Acrylic is kept, and its caption stays see-through.
        for own in [SBT_MICA, SBT_ACRYLIC, SBT_TABBED] {
            let p = plan(&st(false, true, WinBorder::Default, WinBackdrop::Mica), true, Had { corner: None, backdrop: Some(own) });
            assert_eq!(p, vec![(ATTR_DARK, 1)]);
        }
        // An app that asked for no backdrop (DWMSBT_NONE) keeps it.
        assert!(plan(&st(false, false, WinBorder::Default, WinBackdrop::Mica), true, Had { corner: None, backdrop: Some(1) }).is_empty());
        // Small round corners an app asked for stay; "don't round" is rounded.
        assert!(plan(&st(true, false, WinBorder::Default, WinBackdrop::Off), true, Had { corner: Some(CORNER_ROUNDSMALL), backdrop: None }).is_empty());
        assert_eq!(plan(&st(true, false, WinBorder::Default, WinBackdrop::Off), true, Had { corner: Some(1), backdrop: None }), vec![(ATTR_CORNER, CORNER_ROUND)]);
        // Never the accent: the title bar colours are the fixed neutrals.
        for dark in [false, true] {
            let p = plan(&st(false, true, WinBorder::Default, WinBackdrop::Off), dark, Had::default());
            assert!(p.iter().all(|(a, v)| *a != ATTR_CAPTION || *v == colorref(if dark { CAPTION_DARK } else { CAPTION_LIGHT })));
        }
    }

    #[test]
    fn eligibility_filter() {
        let caption = WS_OVERLAPPEDWINDOW.0;
        let popup = WS_POPUP.0;
        let sizing_popup = WS_POPUP.0 | WS_THICKFRAME.0;
        assert!(eligible_by("Notepad", caption, false));
        assert!(eligible_by("Chrome_WidgetWin_1", caption, false));
        assert!(eligible_by("CabinetWClass", sizing_popup, false));
        // Full screen, frameless, consoles and game engines: never.
        assert!(!eligible_by("Notepad", caption, true));
        assert!(!eligible_by("Notepad", popup, false));
        for c in ["ConsoleWindowClass", "UnrealWindow", "unitywndclass", "SDL_app", "Valve001", "GLFW30"] {
            assert!(!eligible_by(c, caption, false), "{c}");
        }
    }

    #[test]
    fn generation_follows_every_choice() {
        let a = st(true, true, WinBorder::Hairline, WinBackdrop::Off);
        assert_ne!(a.generation(false), a.generation(true));
        assert_ne!(a.generation(false), Style { border: WinBorder::None, ..a }.generation(false));
        assert_ne!(a.generation(false), Style { backdrop: WinBackdrop::Mica, ..a }.generation(false));
        assert_ne!(a.generation(false), 0, "0 means never styled");
        assert_eq!(a.generation(true), a.generation(true));
    }

    #[test]
    fn record_file_round_trips_and_skips_junk() {
        let mut s = State::new();
        s.recs.push(Rec { hwnd: 0x1234, pid: 42, name: "my app.exe".into(), gen: 7, changes: vec![Change { attr: ATTR_DARK, ours: 1, back: 0 }, Change { attr: ATTR_BORDER, ours: 5, back: COLOR_DEFAULT }] });
        s.recs.push(Rec { hwnd: 0x99, pid: 1, name: "seen.exe".into(), gen: 7, changes: Vec::new() });
        let text = s.render();
        assert_eq!(text.lines().count(), 1, "windows with nothing changed are not written");
        let back = parse_records(&text);
        assert_eq!(back.len(), 1);
        assert_eq!((back[0].hwnd, back[0].pid, back[0].name.as_str()), (0x1234, 42, "my app.exe"));
        assert_eq!(back[0].changes.iter().map(|c| (c.attr, c.back)).collect::<Vec<_>>(), vec![(ATTR_DARK, 0), (ATTR_BORDER, COLOR_DEFAULT)]);
        assert!(parse_records("x y z\n1 2 99=1 a.exe\n1 2 20=1\n0 2 20=1 a.exe\n5 6 20=x b.exe\n").is_empty());
    }

    #[test]
    fn barred_processes_and_reused_pids() {
        let mut s = State::new();
        s.never_touch(10, "game.exe");
        assert!(s.barred(10, "game.exe"));
        // The pid now names another exe: the entry goes.
        assert!(!s.barred(10, "notepad.exe"));
        assert!(s.never.is_empty());
        // Unknown name at entry: the pid stays barred.
        s.never_touch(11, "");
        assert!(s.barred(11, "anything.exe"));
        // Records of a newly listed game are dropped without touching it.
        s.recs.push(Rec { hwnd: 1, pid: 3, name: "newgame.exe".into(), gen: 1, changes: vec![Change { attr: ATTR_DARK, ours: 1, back: 0 }] });
        s.forget(&|n| n == "newgame.exe");
        assert!(s.recs.is_empty());
    }
}
