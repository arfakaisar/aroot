//! Quick Capture: a small glass field to write down a thought from anywhere (default
//! Ctrl+Alt+Space, `aroot --capture`, the workflow menu). Return puts it as a task into a note.
//!
//! It is Spotlight's sibling (HIG: one look for one kind of thing): the same dark capsule at 30%
//! of the display's height, growing with the lines. At its left the round box of the task to
//! come, in its target's colour: once the note is written it fills and gets its check mark. At
//! its right the target as a pop-up button. Under the field, only when it is needed, a second
//! glass: the targets (Tab, or a click on the button), what went wrong, or the way to
//! workflow.ini while there is no target.
//!  - Return saves, Shift+Return starts a new line, Tab / Shift+Tab go through the targets, a
//!    target's prefix typed first ("k idea") picks it too.
//!  - Esc closes the list, then clears the text (Ctrl+Z brings it back), then closes. A click
//!    elsewhere closes and keeps the draft, selected the next time.
//!  - A note is written on a worker (`features::capture`). If that fails, its text comes back into
//!    the field with the reason under it.
//!
//! Windows as in Spotlight: two glass hosts behind one layered window drawn by us, and a native
//! EDIT that is never drawn for text, selection, clipboard, undo and IME.
//!
//! Safety: no timers while closed, closed at once in game mode.

use std::cell::RefCell;
use std::time::Instant;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::DefSubclassProc;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

use crate::features::settings::CaptureTarget;
use crate::system::shell;
use crate::ui::backdrop::{self, Backdrop, GlassHost};
use crate::ui::gfx::*;
use crate::ui::motion::{ease_in_out, ease_out, Clock, Spring};
use crate::ui::spotlight::{dark_glass, field_palette, set_click_through};
use crate::ui::widgets::spinner;
use crate::ui::widgets::text_field::{self as tf, EM_LIMITTEXT, EN_CHANGE};
use crate::util::log;

mod field; // the hidden EDIT and its keys
#[cfg(aroot_dev)]
mod shots; // off-screen renders (--capture-render)
mod view; // the drawing
mod window; // windows, frames, open/close, saving, window procedure

#[cfg(aroot_dev)]
pub use shots::render_png;
use view::*;
use window::*;

const CLASS: PCWSTR = w!("arootCapture");

// Geometry (DIP).
const WIDTH: f32 = 560.0;
/// One line; further lines add their height.
const FIELD_H: f32 = 64.0;
/// Field to panel.
const GAP: f32 = 12.0;
const PANEL_R: f32 = crate::ui::radii::SPOTLIGHT_PANEL;
const PAD: f32 = 8.0;
/// The list of targets: a pop-up under its button, at the field's right end.
const LIST_W: f32 = 320.0;
const LIST_ROW: f32 = 48.0;
const LIST_MAX: usize = 7;
/// The round box: its centre from the field's left end, and its radius.
const MARK_X: f32 = 34.0;
const MARK_R: f32 = 11.0;
const TEXT_X: f32 = 60.0;
const TEXT_PX: f32 = 18.0;
/// Lines before the text scrolls.
const LINES_MAX: f32 = 8.0;
/// The target's button, and the longest name on it.
const CHIP_H: f32 = 32.0;
const CHIP_MAX: f32 = 130.0;
/// Field top, as a share of the display's height (Spotlight's).
const TOP_SHARE: f32 = 0.30;
const SHADOW: f32 = 32.0;

// Motion (s).
const FADE_IN: f32 = 0.09;
const FADE_OUT: f32 = 0.12;
/// Another target: name and colour.
const SWAP: f32 = 0.20;
/// The written note goes up and out, "Saved to ..." comes after it.
const LEAVE: f32 = 0.18;
const WORDS_AT: f32 = 0.12;
const WORDS: f32 = 0.20;
/// The check mark is drawn once the circle is nearly full.
const CHECK_AT: f32 = 0.10;
const CHECK: f32 = 0.20;
/// A note that takes longer to write shows a spinner.
const SPIN_AFTER: f32 = 0.30;
/// "Nothing to save" (as in Spotlight).
const SHAKE: f32 = 0.36;
const SHAKE_DX: f32 = 9.0;
const SHAKE_CYCLES: f32 = 3.0;
/// The window goes this long after the note was written, unless the next one is begun (ms).
const DONE_MS: u32 = 900;

const TEXT_OPTIONS: D2D1_DRAW_TEXT_OPTIONS = D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
/// The longest note (UTF-16).
const TEXT_LIMIT: usize = 8000;

const WM_CAP_SYNC: u32 = WM_APP + 482;
/// `features::capture::save` is done.
const WM_CAP_SAVED: u32 = WM_APP + 483;
const WM_CAP_HIDE: u32 = WM_APP + 484;
const TIMER_ANIM: usize = 381;
const TIMER_CARET: usize = 382;
const TIMER_DONE: usize = 383;

thread_local! {
    static ST: RefCell<Option<Cap>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------- public entry points

/// Open Quick Capture on `mon` (scale `s`), or close it if it is open. `gentle`: a game is in
/// front, so only the plain request for the foreground is made, and without it nothing stays up.
/// Must run on the UI thread.
pub fn toggle(pal: &Palette, bd: Option<&Backdrop>, mon: RECT, s: f32, gentle: bool) {
    if with(|c| c.open).unwrap_or(false) {
        return close();
    }
    let s = s * crate::ui::textsize::zoom(s, crate::ui::textsize::size(&mon), (WIDTH + 2.0 * SHADOW, 560.0));
    if ST.with(|c| c.try_borrow().is_ok_and(|g| g.is_none())) {
        match unsafe { create(pal, bd, s) } {
            Ok(c) => ST.with(|st| *st.borrow_mut() = Some(c)),
            Err(e) => return log(&format!("quick capture: cannot create the window: {e}")),
        }
    }
    if with(|c| c.prepare_open(pal, mon, s)).is_none() {
        return;
    }
    let Some((bg, fg, edit)) = wins() else { return };
    // Outside the borrow: these send WM_ACTIVATE / WM_SETFOCUS back to us.
    unsafe {
        let _ = ShowWindow(bg, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(fg, SW_SHOW);
        if !(SetForegroundWindow(fg).as_bool() && GetForegroundWindow() == fg) {
            if gentle {
                return hide_now();
            }
            shell::activate_window(fg);
        }
        let _ = SetFocus(Some(edit));
    }
    // A draft is selected: typing replaces it.
    tf::set_sel(edit, 0, -1);
    field::sync_from_edit();
}

/// Fade out; the draft stays.
fn close() {
    if with(|c| c.begin_close()).is_none() {
        if let Some(fg) = ST.with(|c| c.try_borrow().ok().and_then(|g| g.as_ref().map(|c| c.fg))) {
            unsafe {
                let _ = PostMessageW(Some(fg), WM_CAP_HIDE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Hide at once (game mode, display change).
pub fn hide_now() {
    let Some((bg, bg2, fg)) = with(|c| {
        let was = c.shown;
        c.hidden();
        was.then_some((c.bg, c.bg2, c.fg))
    })
    .flatten() else {
        return;
    };
    unsafe {
        // Closed in the middle of a drag: the mouse goes back to the Dock and the menu bar.
        if GetCapture() == fg {
            let _ = ReleaseCapture();
        }
        let _ = ShowWindow(fg, SW_HIDE);
        let _ = ShowWindow(bg, SW_HIDE);
        let _ = ShowWindow(bg2, SW_HIDE);
    }
}

/// One of our windows (never taken for an app in front).
pub fn owns(h: HWND) -> bool {
    !h.is_invalid() && with(|c| [c.fg, c.bg, c.bg2, c.edit].contains(&h)).unwrap_or(false)
}

/// Theme / accent / transparency changed.
pub fn set_palette(pal: &Palette) {
    with(|c| {
        c.view.set_palette(*pal);
        c.set_hosts_dark();
        if c.shown {
            c.draw();
        }
    });
}

/// DWM restart / display change: rebuild the blur (and close, the geometry is stale).
pub fn recover(bd: Option<&Backdrop>) {
    hide_now();
    with(|c| {
        c.host.recover(bd);
        c.host2.recover(bd);
    });
}

/// Quitting (`ui::release`).
pub fn release() {
    drop(ST.with(|c| c.try_borrow_mut().ok().and_then(|mut c| c.take())));
}
