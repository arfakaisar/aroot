//! Glass that follows what is behind it (the light/dark turn of small glass) and glass that has to
//! come back after the session was locked (`session.rs` says when). Driven by messages: no timer.

use windows::core::Result;
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::{create, App, ROLE_GENIE};
use crate::ui::{backdrop, dock::comp};

/// A window is being dragged or resized (the glass follows the screen at full rate until it ends).
pub(crate) fn window_moving() -> bool {
    super::moving()
}

impl App {
    /// `dock_compositor` (ADR-049) as the settings have it: the window for the Dock's visuals is
    /// made or goes. They show once Liquid Glass runs; until then nothing changes.
    pub(super) fn sync_dock_comp(&mut self) {
        let on = self.cfg.dock_compositor && self._backdrop.is_some();
        if on == comp::enabled() {
            return;
        }
        if let (true, Some(bd)) = (on, self._backdrop.as_ref()) {
            // A click-through overlay like the genie's, always above the Dock's own window.
            let make = || -> Result<HWND> {
                unsafe {
                    let h = create(backdrop::EX_STYLE | WS_EX_LAYERED | WS_EX_TRANSPARENT, Some(self.dock.fg), ROLE_GENIE, false)?;
                    let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                    // (It lies on the glass: the glass must not see it.)
                    crate::ui::liquid::exclude(h);
                    Ok(h)
                }
            };
            match comp::spare().map_or_else(make, Ok) {
                Ok(h) => comp::enable(&bd.compositor(), self.dock.fg, h),
                Err(e) => crate::util::log(&format!("dock compositor: no window: {e:?}")),
            }
        } else {
            comp::disable();
        }
    }

    /// `WM_APP_GLASS_TONE`: glass `host` took the other look; its content is drawn to match.
    pub(super) fn glass_tone(&mut self, host: HWND) {
        if self.dock.host.hwnd == host {
            self.render_dock();
            self.start_anim();
            return;
        }
        self.bar_glass_tone(host);
    }

    /// Unlocked: captures start again and all glass is drawn from their first frame; on the DWM
    /// fallback every host gets its backdrop anew. (Waking up, a display change and a DWM restart
    /// rebuild everything: `on_display_change`.) In game mode there is no glass; leaving it
    /// recovers every host.
    pub(super) fn rearm_glass(&mut self) {
        if self.game_mode {
            return;
        }
        if crate::ui::liquid::active() {
            crate::ui::liquid::rearm();
        } else if self.recover_glass() {
            self.retarget_location_hook();
            self.lens_check(true);
        }
    }
}
