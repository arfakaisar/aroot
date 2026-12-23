//! Fades of the bar's popups (menus, window previews): one opacity curve, set on
//! the blur host and the layered content window together.

use std::time::Instant;

use windows::Win32::Foundation::HWND;

use crate::ui::backdrop::GlassHost;
use crate::ui::gfx::{ease_out, Surface};

/// A fade in or out, or none.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Fade {
    None,
    In(Instant),
    Out(Instant),
}

impl Fade {
    /// Opacity now and whether the fade still runs (`fade_in` / `fade_out` in seconds).
    pub fn alpha(&self, fade_in: f32, fade_out: f32) -> (f32, bool) {
        match *self {
            Fade::None => (1.0, false),
            Fade::In(t0) => {
                let t = crate::ui::motion::since(t0) / fade_in;
                (ease_out(t), t < 1.0)
            }
            Fade::Out(t0) => {
                let t = crate::ui::motion::since(t0) / fade_out;
                (1.0 - ease_out(t), t < 1.0)
            }
        }
    }
}

/// Put opacity `a` on a popup: its blur host and its content window (same pixels, only the
/// window's alpha changes: no DIB copy per frame).
pub fn apply(host: &GlassHost, fg: HWND, a: f32) {
    host.set_opacity(a);
    Surface::set_alpha(fg, (a * 255.0) as u8);
}
