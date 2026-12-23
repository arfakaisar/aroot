//! Wi‑Fi in aroot's own UI (macOS): the password sheet (personal and enterprise networks),
//! Join Other Network, the right-click menu of a saved network (Auto-Join / Forget This
//! Network), the join spinner and the Option-click details. A child module of `panel`: it
//! builds `El::Wifi` elements and is reached through a few small hooks in `panel.rs`.
//!
//! Text input copies Spotlight: native EDIT children of the panel window that are never drawn
//! (children of an `UpdateLayeredWindow` window aren't composed), so caret keys, selection,
//! clipboard and IME are the system's own; the fields are drawn from the EDIT's text and
//! selection. The EDITs forward Return / Esc / Tab to the panel window (the app routes those),
//! and a caret blink timer runs only while a field has the focus.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Graphics::Gdi::{MapWindowPoints, HFONT};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_A, VK_CONTROL, VK_MENU};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};

use super::*;
use crate::system::wlan::{self, Details, JoinErr, JoinReq, Sec, WlanRes};
use crate::ui::widgets::inside;
use crate::ui::widgets::text_field::{self as tf, EM_LIMITTEXT, EM_SETPASSWORDCHAR, EM_SETSEL};

#[cfg(aroot_dev)]
mod shots; // off-screen renders (--wifi-render)
#[cfg(aroot_dev)]
pub use shots::render_wifi_shots;

// Element ids (900..1000 belong to this module).
const W_FIELD: u32 = 900; // + field index (0, 1)
const W_SHOW: u32 = 902;
const W_CANCEL: u32 = 903;
const W_JOIN: u32 = 904;
const W_SEC: u32 = 905;
/// The menu's background: takes the pointer, does nothing.
const W_MENU_BG: u32 = 909;
const W_MENU: u32 = 910; // + item index

pub(super) fn owns(id: u32) -> bool {
    (900..1000).contains(&id)
}

const CARET_TIMER: usize = 0x5746;

/// The EDITs changed (text, selection, focus, caret blink): the panel re-reads them.
static DIRTY: AtomicBool = AtomicBool::new(false);
static CARET_ON: AtomicBool = AtomicBool::new(true);

/// Join Other Network's Security choices (macOS order and names).
const OTHER_SECS: [(&str, Sec); 5] = [("None", Sec::Open), ("WPA2/WPA3 Personal", Sec::Wpa2), ("WPA3 Personal", Sec::Wpa3), ("WPA2 Personal", Sec::Wpa2), ("WEP", Sec::Wep)];
const OTHER_DEFAULT: usize = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum SheetKind {
    #[default]
    Password,
    Enterprise,
    Other,
}

/// The sheet shown in place of the network list.
#[derive(Clone, Default)]
pub(super) struct Sheet {
    kind: SheetKind,
    ssid: String,
    raw: Vec<u8>,
    sec: Sec,
    cipher: i32,
    shared_wep: bool,
    /// Join Other Network: index into `OTHER_SECS`.
    other_sec: usize,
    text: [Secret; 2],
    /// EDIT selection per field (UTF-16 indices).
    sel: [(u32, u32); 2],
    show_pw: bool,
    error: Option<String>,
}

impl Sheet {
    fn sec(&self) -> Sec {
        match self.kind {
            SheetKind::Other => OTHER_SECS[self.other_sec.min(OTHER_SECS.len() - 1)].1,
            _ => self.sec,
        }
    }

    /// (label, secret) of each field.
    fn fields(&self) -> Vec<(&'static str, bool)> {
        match self.kind {
            SheetKind::Password => vec![("Password:", true)],
            SheetKind::Enterprise => vec![("Username:", false), ("Password:", true)],
            SheetKind::Other if self.sec() == Sec::Open => vec![("Network Name:", false)],
            SheetKind::Other => vec![("Network Name:", false), ("Password:", true)],
        }
    }

    fn key_idx(&self) -> Option<usize> {
        self.fields().iter().position(|f| f.1)
    }

    fn valid(&self) -> bool {
        let key = self.key_idx().map(|i| self.text[i].as_str()).unwrap_or("");
        match self.kind {
            SheetKind::Password => wlan::key_ok(self.sec, key),
            SheetKind::Enterprise => !self.text[0].trim().is_empty() && !key.is_empty(),
            SheetKind::Other => {
                let n = self.text[0].trim().len();
                (1..=32).contains(&n) && wlan::key_ok(self.sec(), key)
            }
        }
    }

    fn title(&self) -> String {
        match self.kind {
            SheetKind::Password => format!("The Wi‑Fi network “{}” requires a {} password.", self.ssid, self.sec.name()),
            SheetKind::Enterprise => format!("The Wi‑Fi network “{}” requires {} enterprise credentials.", self.ssid, self.sec.name()),
            SheetKind::Other => "Find and join a Wi‑Fi network.".into(),
        }
    }
}

/// A field's text (a password, while typed): its memory is zeroed when it is replaced or
/// dropped, so the key doesn't linger in freed memory. Read through `Deref`.
#[derive(Clone, Default)]
pub(super) struct Secret(String);

impl std::ops::Deref for Secret {
    type Target = String;
    fn deref(&self) -> &String {
        &self.0
    }
}

impl From<&str> for Secret {
    fn from(t: &str) -> Secret {
        Secret(t.to_string())
    }
}

impl Secret {
    fn set(&mut self, t: String) {
        wipe(&mut self.0);
        self.0 = t;
    }

    fn clear(&mut self) {
        wipe(&mut self.0);
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrite a buffer (all of its capacity) with zeros before it is freed.
fn zero<T: Copy + Default>(mut v: Vec<T>) {
    let cap = v.capacity();
    v.clear();
    v.resize(cap, T::default());
    std::hint::black_box(&v);
}

/// Empty `s`, zeroing its memory.
fn wipe(s: &mut String) {
    zero(std::mem::take(s).into_bytes());
}

/// Empty the layout cache, zeroing the field texts it kept (a shown password).
fn clear_lays(lays: &mut Vec<LayEntry>) {
    for (mut t, kind, ..) in lays.drain(..) {
        if kind == 2 {
            wipe(&mut t);
        }
    }
}

#[derive(Clone)]
enum MenuKind {
    /// A saved network's menu (its profile name).
    Network(String),
    Security,
}

#[derive(Clone)]
struct MItem {
    label: String,
    check: bool,
    enabled: bool,
    sep_before: bool,
}

/// A small aroot menu drawn inside the panel (a separate window would deactivate the panel).
#[derive(Clone)]
struct Menu {
    kind: MenuKind,
    /// Wanted top-left (local px); clamped into the glass when laid out.
    x: f32,
    y: f32,
    /// Minimum width (px).
    min_w: f32,
    items: Vec<MItem>,
}

impl WifiUi {
    /// A row's or a field's menu is open.
    pub(super) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }
}

/// Text formats for the sheet (per scale).
struct Fmts {
    s: f32,
    dw: IDWriteFactory,
    title: IDWriteTextFormat,
    small: IDWriteTextFormat,
    field: IDWriteTextFormat,
}

#[derive(Default)]
pub(super) struct WifiUi {
    pub(super) sheet: Option<Sheet>,
    /// The join in flight and the sheet to reopen if it fails.
    join: Option<(String, Sheet)>,
    menu: Option<Menu>,
    edits: [HWND; 2],
    font: HFONT,
    font_s: f32,
    /// The connected network's row, (rect, profile name), for the right-click menu.
    pub(super) rows: Vec<(D2D_RECT_F, String)>,
    /// The join spinner started (it turns static after 10 s, HIG adaptation).
    pub(super) spin: Option<Instant>,
    shake: Option<Instant>,
    /// Opened with Alt held (macOS Option-click): connection details.
    alt: bool,
    details: Option<Details>,
    caret_on: bool,
    fmts: Option<Fmts>,
    /// Text laid out for drawing, kept until the next rebuild: (text, kind, width, height
    /// bits, layout). Frames (shake, hover) draw these instead of laying out again.
    lays: std::cell::RefCell<Vec<LayEntry>>,
}

/// A cached text layout: (text, kind, width bits, height bits, layout).
type LayEntry = (String, u8, u32, u32, IDWriteTextLayout);

/// One drawn element of this module (inside `El::Wifi`).
#[derive(Clone)]
pub(super) enum WEl {
    /// Big Wi‑Fi symbol (with a lock badge when the network needs a password).
    Icon { r: D2D_RECT_F, lock: bool },
    /// Wrapped text (`small` = 12 DIP; `tone` 0 primary, 1 secondary, 2 red).
    Para { r: D2D_RECT_F, t: String, small: bool, tone: u8 },
    /// Form label, right-aligned.
    Label { r: D2D_RECT_F, t: &'static str },
    Field { r: D2D_RECT_F, idx: usize, secret: bool },
    Check { r: D2D_RECT_F, on: bool, label: &'static str },
    Button { r: D2D_RECT_F, label: &'static str, id: u32, default: bool, enabled: bool },
    Popup { r: D2D_RECT_F, label: &'static str },
    Spinner { r: D2D_RECT_F },
    MenuBg { r: D2D_RECT_F },
    MenuItem { r: D2D_RECT_F, label: String, check: bool, enabled: bool, id: u32 },
    MenuSep { r: D2D_RECT_F },
}

fn badge_d(r: &D2D_RECT_F) -> f32 {
    (r.bottom - r.top) * 0.42
}

impl WEl {
    pub(super) fn rect_mut(&mut self) -> &mut D2D_RECT_F {
        match self {
            WEl::Icon { r, .. } | WEl::Para { r, .. } | WEl::Label { r, .. } | WEl::Field { r, .. } | WEl::Check { r, .. } | WEl::Button { r, .. } | WEl::Popup { r, .. } => r,
            WEl::Spinner { r } | WEl::MenuBg { r } | WEl::MenuItem { r, .. } | WEl::MenuSep { r } => r,
        }
    }

    /// Focusable (Tab) elements.
    pub(super) fn rect_id(&self) -> Option<(D2D_RECT_F, u32)> {
        match self {
            WEl::Field { r, idx, .. } => Some((*r, W_FIELD + *idx as u32)),
            WEl::Check { r, .. } => Some((*r, W_SHOW)),
            WEl::Button { r, id, enabled: true, .. } => Some((*r, *id)),
            WEl::Popup { r, .. } => Some((*r, W_SEC)),
            WEl::MenuItem { r, id, enabled: true, .. } => Some((*r, *id)),
            _ => None,
        }
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<u32> {
        match self {
            WEl::MenuBg { r } => inside(r, x, y).then_some(W_MENU_BG),
            // A disabled menu item still belongs to the menu (no row under it lights up).
            WEl::MenuItem { r, id, enabled, .. } => inside(r, x, y).then_some(if *enabled { *id } else { W_MENU_BG }),
            e => e.rect_id().filter(|(r, _)| inside(r, x, y)).map(|(_, id)| id),
        }
    }

    /// Icon-font size this element draws with (created before drawing).
    pub(super) fn glyph_size(&self) -> Option<f32> {
        match self {
            WEl::Icon { r, lock: true } => Some(badge_d(r) * 0.52),
            WEl::Check { r, .. } => Some((r.bottom - r.top) * 0.62),
            WEl::MenuItem { r, .. } => Some((r.bottom - r.top) * 0.46),
            _ => None,
        }
    }

    /// Part of the sheet (shakes on a wrong password).
    fn in_sheet(&self) -> bool {
        !matches!(self, WEl::Spinner { .. } | WEl::MenuBg { .. } | WEl::MenuItem { .. } | WEl::MenuSep { .. })
    }
}

fn wtext(t: &str) -> Vec<u16> {
    t.encode_utf16().collect()
}

impl Fmts {
    fn new(g: &Gfx, s: f32) -> Option<Fmts> {
        let title = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD).ok()?;
        let small = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL).ok()?;
        let field = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL).ok()?;
        unsafe {
            for f in [&title, &small] {
                let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
                let _ = f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
                let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR);
            }
        }
        Some(Fmts { s, dw: g.dw.clone(), title, small, field })
    }

    fn layout(&self, t: &str, small: bool, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let f = if small { &self.small } else { &self.title };
        unsafe { self.dw.CreateTextLayout(&wtext(t), f, w.max(1.0), h.max(1.0)).ok() }
    }

    /// Height of wrapped text in `w` px.
    fn height(&self, t: &str, small: bool, w: f32) -> f32 {
        let Some(l) = self.layout(t, small, w, 10_000.0) else { return 18.0 * self.s };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut m);
        }
        m.height.ceil()
    }
}

/// Close the EDIT's subclass when it is destroyed; forward the dialog keys to the panel.
unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    let notify = || {
        if !DIRTY.swap(true, Ordering::AcqRel) {
            if let Ok(p) = GetParent(hwnd) {
                let _ = PostMessageW(Some(p), controls::WM_APP_PANEL_ASYNC, WPARAM(0), LPARAM(0));
            }
        }
    };
    match msg {
        // The pointer shows the EDIT's I-beam, but clicks belong to the panel (it maps them with
        // DirectWrite, which drew the text): forwarded in the panel's coordinates.
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            if let Ok(p) = GetParent(hwnd) {
                let mut pt = [POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: ((lp.0 >> 16) & 0xFFFF) as i16 as i32 }];
                MapWindowPoints(Some(hwnd), Some(p), &mut pt);
                let m = if msg == WM_LBUTTONDBLCLK { WM_LBUTTONDOWN } else { msg };
                let l = ((pt[0].y as u16 as isize) << 16) | pt[0].x as u16 as isize;
                SendMessageW(p, m, Some(wp), Some(LPARAM(l)));
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wp.0 as u16);
            if matches!(vk, VK_RETURN | VK_ESCAPE | VK_TAB) {
                // Posted (the panel may hide this EDIT while handling it).
                if let Ok(p) = GetParent(hwnd) {
                    let _ = PostMessageW(Some(p), WM_KEYDOWN, wp, lp);
                }
                return LRESULT(0);
            }
            if vk == VK_A && GetKeyState(VK_CONTROL.0 as i32) < 0 {
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                notify();
                return LRESULT(0);
            }
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            CARET_ON.store(true, Ordering::Release);
            notify();
            return r;
        }
        // Return / Esc / Tab / Ctrl+A would beep or insert a box.
        WM_CHAR if matches!(wp.0, 0x0D | 0x1B | 0x09 | 0x01 | 0x7F | 0x0A) => return LRESULT(0),
        m if tf::changes(m) => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            notify();
            return r;
        }
        WM_SETFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            CARET_ON.store(true, Ordering::Release);
            SetTimer(Some(hwnd), CARET_TIMER, tf::blink_ms(), None);
            notify();
            return r;
        }
        WM_KILLFOCUS => {
            let r = DefSubclassProc(hwnd, msg, wp, lp);
            let _ = KillTimer(Some(hwnd), CARET_TIMER);
            notify();
            return r;
        }
        WM_TIMER if wp.0 == CARET_TIMER => {
            CARET_ON.fetch_xor(true, Ordering::AcqRel);
            notify();
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let _ = KillTimer(Some(hwnd), CARET_TIMER);
            let _ = RemoveWindowSubclass(hwnd, Some(edit_proc), 1);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// An error text for a failed join.
fn join_error(kind: SheetKind, err: JoinErr) -> String {
    match err {
        JoinErr::NoAdapter => "No Wi‑Fi adapter".into(),
        JoinErr::Profile => "Windows couldn’t save this network.".into(),
        e if e.bad_key() && kind == SheetKind::Enterprise => "Incorrect username or password".into(),
        e if e.bad_key() => "Incorrect password".into(),
        _ => "Couldn’t join this network.".into(),
    }
}

impl Panel {
    // ------------------------------------------------------------ state

    /// The Wi‑Fi list is on screen (the Wi‑Fi panel or the Control Center's Wi‑Fi view).
    pub(super) fn wifi_shown(&self) -> bool {
        self.kind == Some(PanelKind::Wifi) || (self.kind == Some(PanelKind::Control) && self.view == CcView::Wifi)
    }

    /// A panel opens (`Some`) or closes (`None`): no sheet, menu or join left over. Alt held while
    /// the Wi‑Fi panel opens shows the connection details (macOS Option-click).
    pub(super) fn wifi_reset(&mut self, kind: Option<PanelKind>) {
        self.close_sheet();
        let alt = kind == Some(PanelKind::Wifi) && !self.offscreen && key_down(VK_MENU.0);
        let w = &mut self.wfx;
        w.menu = None;
        w.join = None;
        w.spin = None;
        w.shake = None;
        w.details = None;
        w.alt = alt;
        if alt {
            wlan::details();
        }
    }

    /// The Control Center changed views: the sheet and menu go.
    pub(super) fn wifi_view_changed(&mut self) {
        self.close_sheet();
        self.wfx.menu = None;
    }

    /// Before a rebuild: text formats for this scale, fresh row list.
    pub(super) fn wifi_prepare(&mut self, g: &Gfx) {
        self.wfx.rows.clear();
        clear_lays(self.wfx.lays.get_mut());
        if self.wfx.fmts.as_ref().map(|f| (f.s - self.s).abs() > 0.001).unwrap_or(true) {
            self.wfx.fmts = Fmts::new(g, self.s);
        }
        // Wi‑Fi switched off (or the view went away) under the sheet: close it.
        if self.wfx.sheet.is_some() && (!self.wifi.radio_on || !self.wifi_shown()) {
            self.close_sheet();
        }
    }

    /// A frame is needed (the wrong-password shake; the join spinner has its own timer).
    pub(super) fn wifi_animating(&self) -> bool {
        self.wfx.shake.map(|t| t.elapsed().as_secs_f32() < SHAKE_SECS).unwrap_or(false)
    }

    /// A layout of `t` from the cache (`kind`: 0 title, 1 small, 2 field), made on a miss.
    fn cached_layout(&self, t: &str, kind: u8, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let f = self.wfx.fmts.as_ref()?;
        let (wb, hb) = (w.to_bits(), h.to_bits());
        if let Some(l) = self.wfx.lays.borrow().iter().find(|e| e.1 == kind && e.2 == wb && e.3 == hb && e.0 == t).map(|e| e.4.clone()) {
            return Some(l);
        }
        let l = match kind {
            2 => {
                let w16 = wtext(t);
                let l = unsafe { f.dw.CreateTextLayout(&w16, &f.field, w, h).ok() };
                zero(w16);
                l?
            }
            _ => f.layout(t, kind == 1, w, h)?,
        };
        let mut lays = self.wfx.lays.borrow_mut();
        // Bounded: a rebuild clears it; typing in a field rebuilds.
        if lays.len() >= 32 {
            clear_lays(&mut lays);
        }
        lays.push((t.to_string(), kind, wb, hb, l.clone()));
        Some(l)
    }

    fn ensure_edits(&mut self) -> bool {
        if self.offscreen || self.fg.is_invalid() {
            return false;
        }
        for i in 0..2 {
            if self.wfx.edits[i].is_invalid() {
                let Ok(e) = tf::create_edit(self.fg, false, Some(edit_proc)) else {
                    return false;
                };
                self.wfx.edits[i] = e;
            }
        }
        if (self.wfx.font_s - self.s).abs() > 0.001 {
            // Only for the IME's windows (the field itself is drawn by us).
            let edits = self.wfx.edits;
            tf::set_font(&edits, &mut self.wfx.font, 13.0 * self.s, w!("Segoe UI"));
            self.wfx.font_s = self.s;
        }
        true
    }

    /// Put the sheet's texts into the EDITs (password style, limits, visibility).
    fn load_edits(&mut self) {
        if self.wfx.sheet.is_none() || !self.ensure_edits() {
            return;
        }
        let Some(sh) = &self.wfx.sheet else { return };
        let fields = sh.fields();
        for (i, e) in self.wfx.edits.iter().enumerate() {
            unsafe {
                match fields.get(i) {
                    Some((_, secret)) => {
                        // (A key has at most 64; an account's password may be longer.)
                        let limit = if *secret && sh.kind != SheetKind::Enterprise { 64 } else if sh.kind == SheetKind::Other { 32 } else { 256 };
                        SendMessageW(*e, EM_LIMITTEXT, Some(WPARAM(limit)), None);
                        // A password field blocks copying and IME; Show password reveals it.
                        let pc = if *secret && !sh.show_pw { 0x25CF } else { 0 };
                        SendMessageW(*e, EM_SETPASSWORDCHAR, Some(WPARAM(pc)), None);
                        let _ = SetWindowTextW(*e, &HSTRING::from(sh.text[i].as_str()));
                        let (a, b) = sh.sel[i];
                        SendMessageW(*e, EM_SETSEL, Some(WPARAM(a as usize)), Some(LPARAM(b as isize)));
                        let _ = ShowWindow(*e, SW_SHOWNA);
                    }
                    None => {
                        let _ = SetWindowTextW(*e, w!(""));
                        let _ = ShowWindow(*e, SW_HIDE);
                    }
                }
            }
        }
        DIRTY.store(false, Ordering::Release);
    }

    /// Keyboard focus follows `kbd_focus`: a field's EDIT, or the panel itself.
    fn apply_focus(&self) {
        if self.offscreen || self.fg.is_invalid() {
            return;
        }
        let target = match self.kbd_focus {
            Some(id) if id == W_FIELD || id == W_FIELD + 1 => self.wfx.edits[(id - W_FIELD) as usize],
            _ => self.fg,
        };
        if !target.is_invalid() {
            unsafe {
                let _ = SetFocus(Some(target));
            }
        }
    }

    fn open_sheet(&mut self, mut sh: Sheet, select_key: bool) {
        let first = match sh.kind {
            // The password is what's missing; a retry selects it so typing replaces it.
            SheetKind::Password => 0,
            _ if select_key && sh.error.is_some() => sh.key_idx().unwrap_or(0),
            _ => (0..sh.fields().len()).find(|&i| sh.text[i].is_empty()).unwrap_or(0),
        };
        if select_key {
            if let Some(k) = sh.key_idx() {
                sh.sel[k] = (0, sh.text[k].encode_utf16().count() as u32);
            }
        }
        self.wfx.menu = None;
        self.wfx.sheet = Some(sh);
        self.kbd_focus = Some(W_FIELD + first as u32);
        self.hover = None;
        self.pressed = None;
        self.load_edits();
        CARET_ON.store(true, Ordering::Release);
        self.wfx.caret_on = true;
        self.apply_focus();
    }

    fn close_sheet(&mut self) {
        let had = self.wfx.sheet.take().is_some();
        clear_lays(self.wfx.lays.get_mut());
        if self.kbd_focus.map(owns).unwrap_or(false) {
            self.kbd_focus = None;
        }
        if !had || self.wfx.edits[0].is_invalid() {
            return;
        }
        unsafe {
            // Move the focus off the fields first (a hidden window keeping the focus eats keys).
            if self.open {
                let _ = SetFocus(Some(self.fg));
            }
            for e in self.wfx.edits {
                // Never leave a password in a hidden control.
                let _ = SetWindowTextW(e, w!(""));
                let _ = ShowWindow(e, SW_HIDE);
            }
        }
        DIRTY.store(false, Ordering::Release);
    }

    /// The EDITs told us something changed: copy text / selection / caret. Returns
    /// (text or selection changed: lay out again, only the caret blinked: draw again).
    pub(super) fn wifi_sync(&mut self) -> (bool, bool) {
        if !DIRTY.swap(false, Ordering::AcqRel) {
            return (false, false);
        }
        let caret = CARET_ON.load(Ordering::Acquire);
        let blink = caret != self.wfx.caret_on;
        self.wfx.caret_on = caret;
        let mut changed = false;
        let edits = self.wfx.edits;
        let Some(sh) = &mut self.wfx.sheet else { return (false, blink) };
        for i in 0..sh.fields().len() {
            if edits[i].is_invalid() {
                continue;
            }
            let (mut t, a, b) = tf::edit_text(edits[i]);
            let sel = (a, b);
            if t == *sh.text[i] && sel == sh.sel[i] {
                // (Read again for a caret blink: this copy goes at once.)
                wipe(&mut t);
            } else {
                sh.text[i].set(t);
                sh.sel[i] = sel;
                changed = true;
                // Typing again clears the error (macOS keeps the sheet calm while you retry).
                if sh.error.is_some() && Some(i) == sh.key_idx() {
                    sh.error = None;
                }
            }
        }
        (changed, blink)
    }

    // ------------------------------------------------------------ opening

    /// A click on a network row. Some = handled here (a sheet opened, or Windows' own UI for
    /// networks aroot can't join); None = join it the usual way (saved profile / open network).
    pub(super) fn wifi_join_net(&mut self, g: &Gfx, pal: &Palette, net: &WifiNet) -> Option<Option<Ext>> {
        if !net.profile.is_empty() || !net.secure {
            return None;
        }
        let sec = Sec::from_scan(net.auth, net.cipher, net.secure);
        let kind = match sec {
            // Enhanced Open: no password, just a profile.
            Sec::Owe => {
                self.start_join(g, pal, JoinReq { ssid: net.ssid.clone(), raw: net.raw.clone(), sec, cipher: net.cipher, ..Default::default() }, Sheet::default());
                return Some(None);
            }
            Sec::Unsupported => return Some(Some(Ext::Uri("ms-availablenetworks:"))),
            s if s.enterprise() => SheetKind::Enterprise,
            _ => SheetKind::Password,
        };
        let sh = Sheet {
            kind,
            ssid: net.ssid.clone(),
            raw: net.raw.clone(),
            sec,
            cipher: net.cipher,
            shared_wep: net.auth == DOT11_SHARED_KEY,
            ..Default::default()
        };
        self.open_sheet(sh, false);
        self.relayout(g, pal);
        Some(None)
    }

    /// "Other…": Join Other Network.
    pub(super) fn wifi_open_other(&mut self) {
        if !self.wifi.present || !self.wifi.radio_on {
            return;
        }
        self.open_sheet(Sheet { kind: SheetKind::Other, other_sec: OTHER_DEFAULT, ..Default::default() }, false);
    }

    /// A connection attempt started: the row's spinner turns (at most 10 s).
    pub(super) fn wifi_spin(&mut self) {
        self.wfx.spin = Some(Instant::now());
        // (Its step timer is armed by the relayout that shows it: `arm_spin`.)
    }

    fn start_join(&mut self, g: &Gfx, pal: &Palette, req: JoinReq, mut retry: Sheet) {
        let ssid = req.ssid.clone();
        wlan::join(req);
        retry.error = None;
        self.wfx.join = Some((ssid.clone(), retry));
        self.close_sheet();
        self.connecting = Some((ssid, Instant::now()));
        self.connect_failed = None;
        self.want_refresh = Some(CONNECT_TIMEOUT_MS);
        self.wifi_spin();
        self.relayout(g, pal);
    }

    /// Join (button / Return): only when the input is valid.
    fn sheet_join(&mut self, g: &Gfx, pal: &Palette) {
        let Some(sh) = self.wfx.sheet.clone() else { return };
        if !sh.valid() {
            return;
        }
        let key = sh.key_idx().map(|i| sh.text[i].to_string()).unwrap_or_default();
        let req = match sh.kind {
            SheetKind::Other => {
                let name = sh.text[0].trim().to_string();
                JoinReq { raw: name.as_bytes().to_vec(), ssid: name, sec: sh.sec(), cipher: 4, key, hidden: true, ..Default::default() }
            }
            SheetKind::Enterprise => JoinReq { ssid: sh.ssid.clone(), raw: sh.raw.clone(), sec: sh.sec, cipher: sh.cipher, key, user: sh.text[0].trim().to_string(), ..Default::default() },
            SheetKind::Password => JoinReq { ssid: sh.ssid.clone(), raw: sh.raw.clone(), sec: sh.sec, cipher: sh.cipher, shared_wep: sh.shared_wep, key, ..Default::default() },
        };
        self.start_join(g, pal, req, sh);
    }

    // ------------------------------------------------------------ results

    /// `Res::Wlan` from the worker. May return an action for the app.
    pub(super) fn wifi_res(&mut self, r: WlanRes) -> Option<Ext> {
        match r {
            WlanRes::Joined { ssid } => {
                if self.wfx.join.as_ref().map(|j| j.0 == ssid).unwrap_or(false) {
                    self.wfx.join = None;
                }
            }
            WlanRes::JoinFailed { ssid, err } => {
                if self.connecting.as_ref().map(|c| c.0 == ssid).unwrap_or(false) {
                    self.connecting = None;
                }
                match self.wfx.join.take() {
                    // Back to the sheet with the reason (and a shake), like macOS.
                    // (An Enhanced Open join has no sheet to go back to.)
                    Some((s, mut sh)) if s == ssid && self.wifi_shown() && self.wifi.radio_on && (sh.kind == SheetKind::Other || !sh.ssid.is_empty()) => {
                        sh.error = Some(join_error(sh.kind, err));
                        self.connect_failed = None;
                        self.open_sheet(sh, true);
                        self.wfx.shake = (!crate::ui::appearance::reduce_motion()).then(Instant::now);
                        self.anim_kick = true;
                    }
                    other => {
                        // Not on screen: the row says "Couldn't connect"; another join stays.
                        if other.as_ref().map(|j| j.0 != ssid).unwrap_or(false) {
                            self.wfx.join = other;
                        }
                        self.connect_failed = Some(ssid);
                    }
                }
            }
            WlanRes::Profile { name, auto, editable } => {
                if let Some(Menu { kind: MenuKind::Network(p), items, .. }) = &mut self.wfx.menu {
                    if *p == name {
                        if let Some(it) = items.first_mut() {
                            it.check = auto == Some(true);
                            it.enabled = editable && auto.is_some();
                        }
                    }
                }
            }
            WlanRes::Forgot { ok } => {
                controls::wifi_refresh();
                if !ok {
                    // Windows refused (e.g. a policy profile): its own list can.
                    return Some(Ext::Uri("ms-settings:network-wifisettings"));
                }
            }
            WlanRes::Details(d) => self.wfx.details = d,
        }
        None
    }

    // ------------------------------------------------------------ input

    pub(super) fn wifi_click(&mut self, g: &Gfx, pal: &Palette, id: u32) -> Option<Ext> {
        match id {
            W_SHOW => {
                if let Some(sh) = &mut self.wfx.sheet {
                    sh.show_pw = !sh.show_pw;
                }
                self.load_edits();
                self.apply_focus();
            }
            W_CANCEL => {
                self.close_sheet();
            }
            W_JOIN => {
                self.sheet_join(g, pal);
                return None;
            }
            W_SEC => {
                let r = self.els.iter().find_map(|e| match e {
                    El::Wifi(WEl::Popup { r, .. }) => Some(*r),
                    _ => None,
                })?;
                let sel = self.wfx.sheet.as_ref().map(|s| s.other_sec).unwrap_or(0);
                let items = OTHER_SECS.iter().enumerate().map(|(i, (l, _))| MItem { label: l.to_string(), check: i == sel, enabled: true, sep_before: false }).collect();
                let s = self.s;
                // macOS pop-up: the menu opens with the chosen item over the button.
                self.wfx.menu = Some(Menu { kind: MenuKind::Security, x: r.left - 22.0 * s, y: r.top - 5.0 * s - sel as f32 * MENU_ROW * s - (MENU_ROW * s - (r.bottom - r.top)) / 2.0, min_w: r.right - r.left + 30.0 * s, items });
                self.hover = Some(W_MENU + sel as u32);
            }
            W_MENU_BG => return None,
            n if n >= W_MENU => {
                let i = (n - W_MENU) as usize;
                let m = self.wfx.menu.take()?;
                match m.kind {
                    MenuKind::Security => {
                        if let Some(sh) = &mut self.wfx.sheet {
                            sh.other_sec = i.min(OTHER_SECS.len() - 1);
                            if sh.sec() == Sec::Open {
                                sh.text[1].clear();
                                sh.sel[1] = (0, 0);
                            }
                        }
                        self.load_edits();
                        self.kbd_focus = Some(W_FIELD);
                        self.apply_focus();
                    }
                    MenuKind::Network(profile) => {
                        let auto = m.items.first().map(|it| it.check).unwrap_or(false);
                        match i {
                            0 => wlan::set_auto_join(profile, !auto),
                            _ => wlan::forget(profile),
                        }
                    }
                }
                self.hover = None;
            }
            _ => return None,
        }
        self.relayout(g, pal);
        None
    }

    /// Esc: the menu, then the sheet (back to the list, the panel stays open).
    pub(super) fn wifi_back(&mut self, g: &Gfx, pal: &Palette) -> bool {
        if !self.open {
            return false;
        }
        if self.wfx.menu.take().is_some() {
            self.hover = None;
        } else if self.wfx.sheet.is_some() {
            self.close_sheet();
        } else {
            return false;
        }
        self.relayout(g, pal);
        true
    }

    /// Keys while a sheet or menu is up. Some = handled.
    pub(super) fn wifi_key(&mut self, g: &Gfx, pal: &Palette, vk: u16, shift: bool) -> Option<Option<Ext>> {
        let vk = VIRTUAL_KEY(vk);
        if let Some(m) = &self.wfx.menu {
            let ids: Vec<u32> = m.items.iter().enumerate().filter(|(_, it)| it.enabled).map(|(i, _)| W_MENU + i as u32).collect();
            match vk {
                VK_DOWN | VK_UP | VK_TAB if !ids.is_empty() => {
                    let back = vk == VK_UP || (vk == VK_TAB && shift);
                    let cur = self.hover.and_then(|h| ids.iter().position(|&i| i == h));
                    let n = ids.len() as i32;
                    let k = match cur {
                        Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
                        None => if back { n - 1 } else { 0 },
                    };
                    self.hover = Some(ids[k as usize]);
                    self.render(g, pal);
                }
                VK_RETURN | VK_SPACE => {
                    if let Some(h) = self.hover.filter(|h| ids.contains(h)) {
                        return Some(self.wifi_click(g, pal, h));
                    }
                }
                _ => {}
            }
            return Some(None);
        }
        self.wfx.sheet.as_ref()?;
        match vk {
            // Return is the default button (Join) wherever the focus is (macOS).
            VK_RETURN => {
                self.sheet_join(g, pal);
                Some(None)
            }
            VK_SPACE | VK_DOWN | VK_UP if self.kbd_focus == Some(W_SEC) => Some(self.wifi_click(g, pal, W_SEC)),
            VK_TAB | VK_DOWN | VK_UP => {
                let ids: Vec<u32> = self.els.iter().filter_map(|e| e.rect_id()).map(|(_, id)| id).collect();
                if ids.is_empty() {
                    return Some(None);
                }
                let back = shift || vk == VK_UP;
                let n = ids.len() as i32;
                let cur = self.kbd_focus.and_then(|f| ids.iter().position(|&i| i == f));
                let k = match cur {
                    Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
                    None => if back { n - 1 } else { 0 },
                };
                self.kbd_focus = Some(ids[k as usize]);
                // Tab into a field selects its text (macOS).
                if let Some(i) = self.kbd_focus.filter(|f| *f == W_FIELD || *f == W_FIELD + 1).map(|f| (f - W_FIELD) as usize) {
                    if let Some(e) = self.wfx.edits.get(i).filter(|e| !e.is_invalid()) {
                        unsafe {
                            SendMessageW(*e, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
                        }
                    }
                }
                self.apply_focus();
                self.render(g, pal);
                Some(None)
            }
            _ => None,
        }
    }

    /// Mouse down. true = handled here (menu dismissal, a click into a field).
    pub(super) fn wifi_down(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> bool {
        let h = self.hit(x, y);
        if self.wfx.menu.is_some() {
            if h.map(|h| h >= W_MENU_BG && owns(h)).unwrap_or(false) {
                return false;
            }
            // A click outside the menu only closes it (macOS).
            self.wfx.menu = None;
            self.pressed = None;
            self.hover = None;
            self.relayout(g, pal);
            return true;
        }
        let Some(id) = h.filter(|h| *h == W_FIELD || *h == W_FIELD + 1) else { return false };
        let i = (id - W_FIELD) as usize;
        let (lx, _) = self.local(x, y);
        let at = self.field_index_at(i, lx);
        self.kbd_focus = Some(id);
        self.pressed = None;
        if let Some(sh) = &mut self.wfx.sheet {
            sh.sel[i] = (at, at);
        }
        if let Some(e) = self.wfx.edits.get(i).filter(|e| !e.is_invalid()) {
            unsafe {
                SendMessageW(*e, EM_SETSEL, Some(WPARAM(at as usize)), Some(LPARAM(at as isize)));
            }
        }
        CARET_ON.store(true, Ordering::Release);
        self.wfx.caret_on = true;
        self.apply_focus();
        self.render(g, pal);
        true
    }

    /// Right-click on a saved network: Auto-Join / Forget This Network. Some = handled.
    pub(super) fn wifi_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Option<Ext>> {
        if !self.wifi_shown() || self.drag.is_some() {
            return None;
        }
        if self.wfx.menu.take().is_some() || self.wfx.sheet.is_some() {
            self.relayout(g, pal);
            return Some(None);
        }
        let (lx, ly) = self.local(x, y);
        let profile = match self.hit(x, y).filter(|h| (A_NET..A_BTDEV).contains(h)) {
            Some(h) => {
                let ssid = self.net_rows.get((h - A_NET) as usize)?;
                self.wifi.nets.iter().find(|n| n.ssid == *ssid)?.profile.clone()
            }
            None => self.wfx.rows.iter().find(|(r, _)| inside(r, lx, ly)).map(|(_, p)| p.clone())?,
        };
        if profile.is_empty() {
            return None;
        }
        wlan::profile_info(profile.clone());
        let items = vec![
            MItem { label: "Auto-Join".into(), check: false, enabled: false, sep_before: false },
            MItem { label: "Forget This Network".into(), check: false, enabled: true, sep_before: true },
        ];
        self.wfx.menu = Some(Menu { kind: MenuKind::Network(profile), x: lx, y: ly, min_w: 0.0, items });
        self.pressed = None;
        self.hover = None;
        self.relayout(g, pal);
        Some(None)
    }

    // ------------------------------------------------------------ layout

    /// "Other…" at the end of the network list (macOS): Join Other Network.
    pub(super) fn wifi_other_row(&mut self, y: f32, w: f32, id: u32) -> f32 {
        let s = self.s;
        let h = 30.0 * s;
        let tx = 14.0 * s + 26.0 * s + 10.0 * s;
        self.els.push(El::Row { r: rf(6.0 * s, y, w * s - 6.0 * s, y + h), id });
        self.text(rf(tx, y, w * s - 14.0 * s, y + h), "Other…", Font::Body, false, Align::Left);
        y + h
    }

    /// The connected network's details under its row (Option-click).
    pub(super) fn wifi_details(&mut self, mut y: f32, w: f32) -> f32 {
        let Some(d) = self.wfx.details.clone().filter(|_| self.wfx.alt) else { return y };
        let s = self.s;
        let tx = 14.0 * s + 26.0 * s + 10.0 * s;
        let mut lines = Vec::new();
        for (k, v) in [("IP Address", &d.ip), ("Router", &d.router), ("Security", &d.security), ("BSSID", &d.bssid), ("Channel", &d.channel)] {
            if !v.is_empty() {
                lines.push(format!("{k}: {v}"));
            }
        }
        if let Some(r) = d.rssi {
            lines.push(format!("RSSI: {r} dBm"));
        }
        if d.tx_mbps > 0 {
            lines.push(format!("Tx Rate: {} Mbps", d.tx_mbps));
        }
        if !d.phy.is_empty() {
            lines.push(format!("PHY Mode: {}", d.phy));
        }
        for l in lines {
            self.text(rf(tx, y, w * s - 14.0 * s, y + 15.0 * s), l, Font::Tiny, true, Align::Left);
            y += 15.0 * s;
        }
        y + 4.0 * s
    }

    /// The sheet in place of the list (from `y`, panel width `w` DIP). Returns the bottom.
    pub(super) fn sheet_layout(&mut self, y0: f32, w: f32) -> f32 {
        let Some(sh) = self.wfx.sheet.clone() else { return y0 };
        let s = self.s;
        let (p, wr) = (16.0 * s, w * s - 16.0 * s);
        let push = |p: &mut Panel, e: WEl| p.els.push(El::Wifi(e));
        let mut y = y0 + 8.0 * s;
        let d = 52.0 * s;
        let cx = ((w * s - d) / 2.0).round();
        push(self, WEl::Icon { r: rf(cx, y, cx + d, y + d), lock: sh.sec() != Sec::Open });
        y += d + 12.0 * s;
        let tw = wr - p;
        let height = |p: &Panel, t: &str, small: bool| p.wfx.fmts.as_ref().map(|f| f.height(t, small, tw)).unwrap_or(18.0 * s);
        let title = sh.title();
        let th = height(self, &title, false);
        push(self, WEl::Para { r: rf(p, y, wr, y + th), t: title, small: false, tone: 0 });
        y += th;
        if sh.kind == SheetKind::Other {
            let t = "Enter the name and security type of the network you want to join.";
            let h = height(self, t, true);
            y += 4.0 * s;
            push(self, WEl::Para { r: rf(p, y, wr, y + h), t: t.into(), small: true, tone: 1 });
            y += h;
        }
        if let Some(e) = &sh.error {
            let h = height(self, e, true);
            y += 6.0 * s;
            push(self, WEl::Para { r: rf(p, y, wr, y + h), t: e.clone(), small: true, tone: 2 });
            y += h;
        }
        y += 16.0 * s;

        // ---- form: right-aligned labels, fields
        let lw = if sh.kind == SheetKind::Other { 92.0 } else { 68.0 } * s;
        let fx = p + lw + 8.0 * s;
        let fh = 26.0 * s;
        let margin = (30.0 * s).ceil();
        let fields = sh.fields();
        let mut place = Vec::new();
        for (i, (label, secret)) in fields.iter().enumerate() {
            if sh.kind == SheetKind::Other && i == 1 {
                // Security sits between the name and the password.
                push(self, WEl::Label { r: rf(p, y, p + lw, y + fh), t: "Security:" });
                push(self, WEl::Popup { r: rf(fx, y, wr, y + fh), label: OTHER_SECS[sh.other_sec].0 });
                y += fh + 10.0 * s;
            }
            push(self, WEl::Label { r: rf(p, y, p + lw, y + fh), t: label });
            let r = rf(fx, y, wr, y + fh);
            push(self, WEl::Field { r, idx: i, secret: *secret });
            place.push(r);
            y += fh + 10.0 * s;
        }
        if sh.kind == SheetKind::Other && fields.len() == 1 {
            push(self, WEl::Label { r: rf(p, y, p + lw, y + fh), t: "Security:" });
            push(self, WEl::Popup { r: rf(fx, y, wr, y + fh), label: OTHER_SECS[sh.other_sec].0 });
            y += fh + 10.0 * s;
        }
        if sh.key_idx().is_some() {
            push(self, WEl::Check { r: rf(fx, y, wr, y + 16.0 * s), on: sh.show_pw, label: "Show password" });
            y += 16.0 * s + 6.0 * s;
        }
        y += 12.0 * s;

        // ---- Cancel / Join (default, trailing)
        let (bw, bh, gap) = (84.0 * s, 28.0 * s, 10.0 * s);
        push(self, WEl::Button { r: rf(wr - 2.0 * bw - gap, y, wr - bw - gap, y + bh), label: "Cancel", id: W_CANCEL, default: false, enabled: true });
        push(self, WEl::Button { r: rf(wr - bw, y, wr, y + bh), label: "Join", id: W_JOIN, default: true, enabled: sh.valid() });
        y += bh + 14.0 * s;

        // The EDITs sit on their fields (the IME's windows appear there).
        if !self.offscreen {
            for (i, r) in place.iter().enumerate() {
                if let Some(e) = self.wfx.edits.get(i).filter(|e| !e.is_invalid()) {
                    unsafe {
                        let _ = SetWindowPos(*e, None, (margin + r.left) as i32, (margin + r.top) as i32, (r.right - r.left) as i32, (r.bottom - r.top) as i32, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
        }
        y
    }

    /// The open menu, on top of everything (laid out inside the glass: `w` DIP, `h` px).
    pub(super) fn wifi_overlay(&mut self, w: f32, h: f32) {
        let Some(m) = self.wfx.menu.clone() else { return };
        let s = self.s;
        let (pad, row, sep) = (5.0 * s, MENU_ROW * s, 11.0 * s);
        let mw = (196.0 * s).max(m.min_w);
        let mh = pad * 2.0 + m.items.iter().map(|it| row + if it.sep_before { sep } else { 0.0 }).sum::<f32>();
        let x = clampf(m.x, 6.0 * s, w * s - mw - 6.0 * s);
        let y = clampf(m.y, 6.0 * s, h - mh - 6.0 * s);
        self.els.push(El::Wifi(WEl::MenuBg { r: rf(x, y, x + mw, y + mh) }));
        let mut t = y + pad;
        for (i, it) in m.items.iter().enumerate() {
            if it.sep_before {
                self.els.push(El::Wifi(WEl::MenuSep { r: rf(x + pad, t, x + mw - pad, t + sep) }));
                t += sep;
            }
            self.els.push(El::Wifi(WEl::MenuItem { r: rf(x + pad, t, x + mw - pad, t + row), label: it.label.clone(), check: it.check, enabled: it.enabled, id: W_MENU + i as u32 }));
            t += row;
        }
    }

    // ------------------------------------------------------------ fields

    /// The text shown in field `i` (bullets for a hidden password).
    fn field_display(&self, i: usize, secret: bool) -> String {
        let Some(sh) = &self.wfx.sheet else { return String::new() };
        let t = &sh.text[i];
        if secret && !sh.show_pw {
            "•".repeat(t.encode_utf16().count())
        } else {
            t.to_string()
        }
    }

    /// Layout of field `i`'s text and its x offset (scrolled so the caret stays visible).
    fn field_layout(&self, i: usize, secret: bool, r: &D2D_RECT_F) -> Option<(IDWriteTextLayout, f32)> {
        let mut text = self.field_display(i, secret);
        let l = self.cached_layout(&text, 2, 100_000.0, r.bottom - r.top);
        wipe(&mut text);
        let l = l?;
        let caret = self.wfx.sheet.as_ref().map(|s| s.sel[i].1).unwrap_or(0);
        let (cx, _, _) = tf::caret_pos(&l, caret);
        let pad = 7.0 * self.s;
        let avail = r.right - r.left - pad * 2.0;
        let scroll = (cx - avail).max(0.0);
        Some((l, r.left + pad - scroll))
    }

    fn field_index_at(&self, i: usize, lx: f32) -> u32 {
        let Some((r, secret)) = self.els.iter().find_map(|e| match e {
            El::Wifi(WEl::Field { r, idx, secret }) if *idx == i => Some((*r, *secret)),
            _ => None,
        }) else {
            return 0;
        };
        let Some((l, x0)) = self.field_layout(i, secret, &r) else { return 0 };
        tf::index_at(&l, lx - x0, (r.bottom - r.top) / 2.0)
    }

    // ------------------------------------------------------------ drawing

    fn shake_dx(&self) -> f32 {
        let Some(t) = self.wfx.shake else { return 0.0 };
        let t = t.elapsed().as_secs_f32();
        if t >= SHAKE_SECS {
            return 0.0;
        }
        (t * std::f32::consts::TAU * 7.0).sin() * 9.0 * self.s * (1.0 - t / SHAKE_SECS)
    }

    pub(super) unsafe fn draw_wifi_el(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, e: &WEl, live: bool) {
        // The sheet shakes sideways after a wrong password.
        let dx = if e.in_sheet() { self.shake_dx() } else { 0.0 };
        if dx == 0.0 {
            return self.draw_wel(g, rt, brush, pal, e, live);
        }
        let mut saved = Matrix3x2::identity();
        rt.GetTransform(&mut saved);
        let mut m = saved;
        m.M31 += dx;
        rt.SetTransform(&m);
        self.draw_wel(g, rt, brush, pal, e, live);
        rt.SetTransform(&saved);
    }

    unsafe fn draw_wel(&self, g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, e: &WEl, live: bool) {
        let s = self.s;
        let glyph = |ch: char, r: &D2D_RECT_F, size: f32, c: D2D1_COLOR_F| {
            let key = (size * 10.0) as u32;
            if let Some((_, f)) = self.glyphs.iter().find(|(k, _)| *k == key) {
                brush.SetColor(&c);
                let mut buf = [0u16; 2];
                rt.DrawText(ch.encode_utf16(&mut buf), f, r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        };
        let text = |t: &str, f: Font, a: Align, r: &D2D_RECT_F, c: D2D1_COLOR_F| {
            if let Some(fmt) = self.font(f, a) {
                brush.SetColor(&c);
                draw_str(rt, t, fmt, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        };
        let focused = |id: u32| live && self.kbd_focus == Some(id);
        let pressed = |id: u32| live && self.pressed == Some(id) && self.hover == Some(id);
        // Keyboard focus ring hugging the control's own corners.
        let ring = |r: &D2D_RECT_F, rad: f32| wg::focus_ring(rt, brush, r, rad, pal, s);
        // macOS push button / pop-up face.
        let face = |r: &D2D_RECT_F, rad: f32, down: bool| wg::button::draw_bezel(rt, brush, r, rad, down, pal, s);
        match e {
            WEl::Icon { r, lock } => {
                let d = r.bottom - r.top;
                let c = pt((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
                brush.SetColor(&pal.accent);
                rt.FillEllipse(&D2D1_ELLIPSE { point: c, radiusX: d / 2.0, radiusY: d / 2.0 }, brush);
                brush.SetColor(&pal.on_accent);
                bar::draw_wifi(rt, brush, g, c.X, c.Y - d * 0.06, d / 34.0, 3, pal.on_accent);
                if !*lock {
                    return;
                }
                // Lock badge at the lower right.
                let bd = badge_d(r);
                let bc = pt(r.right - bd * 0.42, r.bottom - bd * 0.42);
                let bg = if pal.hc { pal.card } else if pal.dark { col(0.24, 0.24, 0.26, 1.0) } else { col(1.0, 1.0, 1.0, 1.0) };
                brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.35 } else { 0.14 }));
                rt.FillEllipse(&D2D1_ELLIPSE { point: pt(bc.X, bc.Y + 0.8 * s), radiusX: bd / 2.0 + 0.5 * s, radiusY: bd / 2.0 + 0.5 * s }, brush);
                brush.SetColor(&bg);
                rt.FillEllipse(&D2D1_ELLIPSE { point: bc, radiusX: bd / 2.0, radiusY: bd / 2.0 }, brush);
                glyph(G_LOCK, &rf(bc.X - bd / 2.0, bc.Y - bd / 2.0, bc.X + bd / 2.0, bc.Y + bd / 2.0), bd * 0.52, pal.text);
            }
            WEl::Para { r, t, small, tone } => {
                if let Some(l) = self.cached_layout(t, *small as u8, r.right - r.left, r.bottom - r.top) {
                    brush.SetColor(match tone {
                        1 => &pal.text2,
                        2 => &pal.red,
                        _ => &pal.text,
                    });
                    rt.DrawTextLayout(pt(r.left, r.top), &l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }
            WEl::Label { r, t } => text(t, Font::Body, Align::Right, r, pal.text),
            WEl::Field { r, idx, secret } => {
                let rad = crate::ui::radii::FIELD * s;
                let id = W_FIELD + *idx as u32;
                let fill = if pal.hc { pal.opaque.unwrap_or(pal.card) } else if pal.dark { col(1.0, 1.0, 1.0, 0.08) } else { col(1.0, 1.0, 1.0, 0.92) };
                brush.SetColor(&fill);
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
                let edge = if pal.hc { pal.text } else if pal.dark { col(1.0, 1.0, 1.0, 0.16) } else { col(0.0, 0.0, 0.0, 0.16) };
                brush.SetColor(&edge);
                let i = 0.5;
                rt.DrawRoundedRectangle(&rr(r.left + i, r.top + i, r.right - i, r.bottom - i, rad - i), brush, 1.0, None);
                let foc = focused(id);
                if foc {
                    // macOS text-field focus ring: a soft accent band around the field.
                    brush.SetColor(&with_a(pal.accent, if pal.hc { 1.0 } else { 0.55 }));
                    let m = 1.75 * s;
                    rt.DrawRoundedRectangle(&rr(r.left - m, r.top - m, r.right + m, r.bottom + m, rad + m), brush, 3.5 * s, None);
                }
                let Some(sh) = &self.wfx.sheet else { return };
                let inner = rf(r.left + 2.0 * s, r.top, r.right - 2.0 * s, r.bottom);
                rt.PushAxisAlignedClip(&inner, D2D1_ANTIALIAS_MODE_ALIASED);
                if let Some((l, x0)) = self.field_layout(*idx, *secret, r) {
                    let (a, b) = sh.sel[*idx];
                    let caret_on = self.wfx.caret_on || self.offscreen;
                    let h = r.bottom - r.top;
                    let look = tf::Look { sel: (a, b), caret: (foc && caret_on).then_some(b), focused: foc, caret_w: (1.5 * s).round().max(1.0), empty_line: (h * 0.2, h * 0.6) };
                    tf::draw(rt, brush, &l, x0, r.top, &look, pal.text, pal);
                }
                rt.PopAxisAlignedClip();
            }
            WEl::Check { r, on, label } => {
                let bs = 14.0 * s;
                let br = rf(r.left, r.top + (r.bottom - r.top - bs) / 2.0, r.left + bs, r.top + (r.bottom - r.top + bs) / 2.0);
                let rad = 3.5 * s;
                if *on {
                    brush.SetColor(&pal.accent);
                    rt.FillRoundedRectangle(&rr(br.left, br.top, br.right, br.bottom, rad), brush);
                    glyph(G_CHECK, &br, (r.bottom - r.top) * 0.62, pal.on_accent);
                } else {
                    face(&br, rad, pressed(W_SHOW));
                }
                text(label, Font::Body, Align::Left, &rf(br.right + 6.0 * s, r.top - 2.0 * s, r.right, r.bottom + 2.0 * s), pal.text);
                if focused(W_SHOW) {
                    ring(&br, rad);
                }
            }
            WEl::Button { r, label, id, default, enabled } => {
                let rad = 6.0 * s;
                let down = pressed(*id);
                if *default && *enabled {
                    let tc = wg::button::draw_default_bezel(rt, brush, r, rad, down, pal, s);
                    text(label, Font::Body, Align::Center, r, tc);
                } else {
                    face(r, rad, down);
                    text(label, Font::Body, Align::Center, r, if *enabled { pal.text } else { pal.text3 });
                }
                if focused(*id) {
                    ring(r, rad);
                }
            }
            WEl::Popup { r, label } => {
                let rad = 6.0 * s;
                face(r, rad, pressed(W_SEC));
                text(label, Font::Body, Align::Left, &rf(r.left + 9.0 * s, r.top, r.right - 26.0 * s, r.bottom), pal.text);
                // The pop-up's arrows: an accent cap with ⌃⌄ (macOS).
                let h = r.bottom - r.top - 6.0 * s;
                let ar = rf(r.right - 3.0 * s - h, r.top + 3.0 * s, r.right - 3.0 * s, r.bottom - 3.0 * s);
                brush.SetColor(&pal.accent);
                rt.FillRoundedRectangle(&rr(ar.left, ar.top, ar.right, ar.bottom, 4.0 * s), brush);
                let (cx, cy) = ((ar.left + ar.right) / 2.0, (ar.top + ar.bottom) / 2.0);
                let (aw, ah, gap) = (3.2 * s, 2.4 * s, 1.6 * s);
                brush.SetColor(&pal.on_accent);
                let sw = (1.3 * s).max(1.0);
                for dir in [-1.0f32, 1.0] {
                    let tip = cy + dir * (gap + ah);
                    let base = cy + dir * gap;
                    rt.DrawLine(pt(cx - aw, base), pt(cx, tip), brush, sw, &g.round);
                    rt.DrawLine(pt(cx, tip), pt(cx + aw, base), brush, sw, &g.round);
                }
                if focused(W_SEC) {
                    ring(r, rad);
                }
            }
            WEl::Spinner { r } => {
                // Turns for at most 10 s (then still), never off-screen.
                let step = match self.wfx.spin {
                    Some(t) if t.elapsed().as_secs_f32() < wg::spinner::MAX_SECS && !self.offscreen => (t.elapsed().as_secs_f32() * 12.0) as i64,
                    _ => 0,
                };
                let (cx, cy) = wg::center(r);
                wg::spinner::draw(rt, brush, g, cx, cy, 7.5 * s, step, pal, s);
            }
            WEl::MenuBg { r } => {
                // Solid: there is no blur behind a menu drawn inside the panel.
                let tint = if pal.hc { pal.menu_glass } else if pal.dark { col(0.17, 0.17, 0.18, 1.0) } else { col(0.97, 0.97, 0.98, 1.0) };
                draw_glass_as(Glass::Solo, g, rt, *r, 10.0 * s, s, pal, tint, true);
            }
            WEl::MenuItem { r, label, check, enabled, id } => {
                let hot = live && *enabled && self.hover == Some(*id);
                if hot {
                    brush.SetColor(&pal.accent);
                    rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, 5.0 * s), brush);
                }
                let c = if hot {
                    pal.on_accent
                } else if *enabled {
                    pal.text
                } else {
                    pal.text3
                };
                if *check {
                    glyph(G_CHECK, &rf(r.left, r.top, r.left + 18.0 * s, r.bottom), (r.bottom - r.top) * 0.46, c);
                }
                text(label, Font::Body, Align::Left, &rf(r.left + 18.0 * s, r.top, r.right - 8.0 * s, r.bottom), c);
            }
            WEl::MenuSep { r } => {
                brush.SetColor(&pal.separator);
                let y = ((r.top + r.bottom) / 2.0).round() + 0.5;
                rt.DrawLine(pt(r.left + 7.0 * s, y), pt(r.right - 7.0 * s, y), brush, 1.0, None);
            }
        }
    }
}

/// A wrong password shakes the sheet this long (macOS).
const SHAKE_SECS: f32 = 0.45;
/// Menu row height (DIP), as aroot's menus.
const MENU_ROW: f32 = 24.0;
/// `DOT11_AUTH_ALGO_80211_SHARED_KEY`: WEP with shared-key authentication.
const DOT11_SHARED_KEY: i32 = 2;
