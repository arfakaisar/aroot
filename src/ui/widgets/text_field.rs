//! Text fields drawn by us over a native EDIT: the EDIT (a child that is never drawn when its
//! parent is an `UpdateLayeredWindow` window) keeps the text, caret keys, selection, clipboard
//! and IME; we read its text and selection back and draw them with DirectWrite, so clicks are
//! mapped with the same layout (`index_at`). A caret blink timer runs only while a caret shows.

use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{ID2D1RenderTarget, ID2D1SolidColorBrush, D2D1_DRAW_TEXT_OPTIONS_NONE};
use windows::Win32::Graphics::DirectWrite::{IDWriteTextLayout, DWRITE_HIT_TEST_METRICS};
use windows::Win32::Graphics::Gdi::{CreateFontW, DeleteObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, HFONT, OUT_DEFAULT_PRECIS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{SetWindowSubclass, SUBCLASSPROC};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::gfx::{pt, rf, with_a, Palette};

pub const EM_GETSEL: u32 = 0x00B0;
pub const EM_SETSEL: u32 = 0x00B1;
pub const EM_REPLACESEL: u32 = 0x00C2;
pub const EM_LIMITTEXT: u32 = 0x00C5;
pub const EM_SETPASSWORDCHAR: u32 = 0x00CC;
pub const EN_CHANGE: u32 = 0x0300;

/// A single-line EDIT child of `parent` (`visible` = shown at once), subclassed with `proc_`.
pub fn create_edit(parent: HWND, visible: bool, proc_: SUBCLASSPROC) -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let vis = if visible { WS_VISIBLE } else { WINDOW_STYLE(0) };
        let e = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), WS_CHILD | vis | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 10, 10, Some(parent), None, Some(hinst.into()), None)?;
        let _ = SetWindowSubclass(e, proc_, 1, 0);
        Ok(e)
    }
}

/// An EDIT child for text of several lines, subclassed with `proc_`. It never wraps: lines wrap in
/// the layout that draws them.
pub fn create_text_edit(parent: HWND, proc_: SUBCLASSPROC) -> Result<HWND> {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let style = WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL | ES_WANTRETURN) as u32);
        let e = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE | style, 0, 0, 10, 10, Some(parent), None, Some(hinst.into()), None)?;
        let _ = SetWindowSubclass(e, proc_, 1, 0);
        Ok(e)
    }
}

/// A Segoe font of `px` px for an EDIT (only its IME windows use it: the text is drawn by us),
/// replacing `old` (deleted).
pub fn set_font(edits: &[HWND], old: &mut HFONT, px: f32, face: PCWSTR) {
    unsafe {
        let f = CreateFontW(-px.round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, face);
        for e in edits {
            SendMessageW(*e, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(0)));
        }
        if !old.is_invalid() {
            let _ = DeleteObject((*old).into());
        }
        *old = f;
    }
}

/// The EDIT's text and selection (UTF-16 indices).
pub fn edit_text(edit: HWND) -> (String, u32, u32) {
    unsafe {
        let n = GetWindowTextLengthW(edit).max(0) as usize;
        let mut buf = vec![0u16; n + 1];
        let got = GetWindowTextW(edit, &mut buf).max(0) as usize;
        let (mut a, mut b) = (0u32, 0u32);
        SendMessageW(edit, EM_GETSEL, Some(WPARAM(&mut a as *mut u32 as usize)), Some(LPARAM(&mut b as *mut u32 as isize)));
        (String::from_utf16_lossy(&buf[..got]), a, b)
    }
}

/// Select `a..b` in the EDIT (`b` = -1: to the end).
pub fn set_sel(edit: HWND, a: usize, b: isize) {
    unsafe {
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(a)), Some(LPARAM(b)));
    }
}

/// Put `text` where the selection is (Ctrl+Z takes it back).
pub fn replace_sel(edit: HWND, text: &str) {
    let t = HSTRING::from(text);
    unsafe {
        SendMessageW(edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(t.as_ptr() as isize)));
    }
}

/// Put `text` into the EDIT with the caret at the end.
pub fn set_text_end(edit: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(edit, &HSTRING::from(text));
    }
    let n = text.encode_utf16().count();
    set_sel(edit, n, n as isize);
}

/// Messages after which the EDIT's text or selection may have changed.
pub fn changes(msg: u32) -> bool {
    matches!(msg, WM_CHAR | WM_KEYUP | WM_PASTE | WM_CUT | WM_CLEAR | WM_UNDO | WM_IME_COMPOSITION | WM_IME_ENDCOMPOSITION)
}

/// The system caret blink period (ms), kept to a sane range.
pub fn blink_ms() -> u32 {
    unsafe { GetCaretBlinkTime().clamp(300, 1200) }
}

fn is_space(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(|c| !c.is_alphanumeric())
}

/// Start of the word before `i` (Ctrl+Backspace, double-click).
pub fn word_start(t: &[u16], i: usize) -> usize {
    let mut j = i.min(t.len());
    while j > 0 && is_space(t[j - 1]) {
        j -= 1;
    }
    while j > 0 && !is_space(t[j - 1]) {
        j -= 1;
    }
    j
}

/// End of the word at `i`.
pub fn word_end(t: &[u16], i: usize) -> usize {
    let mut j = i.min(t.len());
    while j < t.len() && !is_space(t[j]) {
        j += 1;
    }
    j
}

/// The word a double-click at text position `i` selects (`a..b`).
pub fn word_at(t: &[u16], i: usize) -> (usize, usize) {
    let n = t.len();
    let a = if i >= n { word_start(t, n) } else { word_start(t, (i + 1).min(n)).min(i) };
    (a, word_end(t, i).max(a))
}

/// Horizontal scroll that keeps the caret (at `cx` in a text `text_w` wide) inside `area` px,
/// moving as little as possible from `scroll` (and back a third of the field when it goes left).
pub fn fit_scroll(cx: f32, text_w: f32, area: f32, scroll: f32) -> f32 {
    if text_w <= area {
        return 0.0;
    }
    let mut sc = scroll;
    if cx - sc > area {
        sc = cx - area;
    } else if cx < sc {
        sc = (cx - area * 0.3).max(0.0);
    }
    sc.clamp(0.0, (text_w - area).max(0.0))
}

/// x of text position `i` in `l`, and the line's top and height.
pub fn caret_pos(l: &IDWriteTextLayout, i: u32) -> (f32, f32, f32) {
    let (mut x, mut y) = (0.0f32, 0.0f32);
    let mut m = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        let _ = l.HitTestTextPosition(i, false, &mut x, &mut y, &mut m);
    }
    (x, m.top, m.height)
}

/// Text position under (`x`, `y`) in layout coordinates (the nearer side of the character).
pub fn index_at(l: &IDWriteTextLayout, x: f32, y: f32) -> u32 {
    let (mut trailing, mut inside) = (BOOL(0), BOOL(0));
    let mut m = DWRITE_HIT_TEST_METRICS::default();
    unsafe {
        let _ = l.HitTestPoint(x, y, &mut trailing, &mut inside, &mut m);
    }
    m.textPosition + if trailing.as_bool() { m.length } else { 0 }
}

/// What a field shows: its selection `sel` (UTF-16, either order) and, when drawn, a caret at
/// that text position.
pub struct Look {
    pub sel: (u32, u32),
    pub caret: Option<u32>,
    pub focused: bool,
    /// Caret width (px).
    pub caret_w: f32,
    /// Caret top and height when the line has none (empty text): (top, height).
    pub empty_line: (f32, f32),
}

/// Draw the field's selection, text and caret with the layout's origin at (x0, top).
///
/// # Safety
/// `rt` must be between `BeginDraw` and `EndDraw`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn draw(rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, l: &IDWriteTextLayout, x0: f32, top: f32, look: &Look, text: D2D1_COLOR_F, pal: &Palette) {
    let (a, b) = look.sel;
    if a != b {
        let (xa, t, h) = caret_pos(l, a.min(b));
        let (xb, _, _) = caret_pos(l, a.max(b));
        let hl = crate::ui::appearance::highlight(pal.accent, pal.dark);
        brush.SetColor(&with_a(hl, if look.focused { 0.32 } else { 0.16 }));
        rt.FillRectangle(&rf(x0 + xa, top + t, x0 + xb, top + t + h), brush);
    }
    brush.SetColor(&text);
    rt.DrawTextLayout(pt(x0, top), l, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
    if let Some(c) = look.caret.filter(|_| a == b) {
        let (cx, t, h) = caret_pos(l, c);
        let (t, h) = if h > 0.0 { (t, h) } else { look.empty_line };
        brush.SetColor(&pal.accent);
        let x = (x0 + cx).round();
        rt.FillRectangle(&rf(x, (top + t).round(), x + look.caret_w, (top + t + h).round()), brush);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(t: &str) -> Vec<u16> {
        t.encode_utf16().collect()
    }

    #[test]
    fn words() {
        let t = u("open  my-file.txt");
        assert_eq!(word_start(&t, t.len()), 14);
        assert_eq!(word_start(&t, 14), 9);
        assert_eq!(word_start(&t, 6), 0);
        assert_eq!(word_start(&t, 0), 0);
        assert_eq!(word_end(&t, 0), 4);
        assert_eq!(word_end(&t, 9), 13);
        assert_eq!(word_end(&t, 8), 8);
        assert_eq!(word_end(&t, 99), t.len());
        assert_eq!(word_at(&t, 1), (0, 4));
        assert_eq!(word_at(&t, 9), (9, 13));
        assert_eq!(word_at(&t, t.len()), (14, 17));
        assert_eq!(word_start(&[], 3), 0);
    }

    #[test]
    fn scrolling_keeps_the_caret_in_view() {
        // Short text: never scrolled.
        assert_eq!(fit_scroll(50.0, 80.0, 100.0, 30.0), 0.0);
        // The caret ran off the right: just enough to show it.
        assert_eq!(fit_scroll(250.0, 300.0, 100.0, 0.0), 150.0);
        // Inside the view: unchanged.
        assert_eq!(fit_scroll(180.0, 300.0, 100.0, 150.0), 150.0);
        // Off the left: back a third of the field.
        assert_eq!(fit_scroll(100.0, 300.0, 100.0, 150.0), 70.0);
        // Never past the text's end.
        assert_eq!(fit_scroll(300.0, 300.0, 100.0, 250.0), 200.0);
    }
}
