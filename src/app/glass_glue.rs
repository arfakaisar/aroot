//! Glass that follows what is behind it (the light/dark turn of small glass) and glass that has to
//! come back after the session was locked. Driven by messages and the foreground event that exist
//! anyway: no timer, no registration.

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::HWND;

use crate::system::sysinfo;

use super::App;

/// The lock screen was in front: the next foreground change is the way back.
static LOCKED: AtomicBool = AtomicBool::new(false);

/// What a foreground change does to the glass: (was locked, the lock screen is in front now) ->
/// (locked from now on, re-arm the glass).
fn unlock(was: bool, lock_screen: bool, no_window: bool) -> (bool, bool) {
    // Between the lock screen and the desktop nothing is in front for a moment: still locked.
    let locked = lock_screen || (was && no_window);
    (locked, was && !locked)
}

/// A window is being dragged or resized (the glass follows the screen at full rate until it ends).
pub(crate) fn window_moving() -> bool {
    super::moving()
}

impl App {
    /// `WM_APP_GLASS_TONE`: glass `host` took the other look; its content is drawn to match.
    pub(super) fn glass_tone(&mut self, host: HWND) {
        if self.dock.host.hwnd == host {
            self.render_dock();
            self.start_anim();
            return;
        }
        self.bar_glass_tone(host);
    }

    /// Every foreground change: after the lock screen the glass is re-armed.
    pub(super) fn glass_foreground(&mut self, fg: HWND) {
        // Only a Windows shell surface is worth a look at its process (by name, no handle).
        let lock_screen = !fg.is_invalid()
            && sysinfo::class_name(fg) == "Windows.UI.Core.CoreWindow"
            && self.procs.name(sysinfo::window_pid(fg)).is_some_and(|n| n.eq_ignore_ascii_case("LockApp.exe"));
        let (locked, back) = unlock(LOCKED.load(Ordering::Relaxed), lock_screen, fg.is_invalid());
        LOCKED.store(locked, Ordering::Relaxed);
        if back {
            self.rearm_glass();
        }
    }

    /// Unlocked: captures start again and all glass is drawn from their first frame; on the DWM
    /// fallback every host gets its backdrop anew. (Waking up, a display change and a DWM restart
    /// rebuild everything: `on_display_change`.) In game mode there is no glass; leaving it
    /// recovers every host.
    fn rearm_glass(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::unlock;

    #[test]
    fn rearms_once_after_the_lock_screen() {
        assert_eq!(unlock(false, false, false), (false, false), "an ordinary app switch");
        assert_eq!(unlock(false, true, false), (true, false), "locked");
        assert_eq!(unlock(true, false, true), (true, false), "the sign-in screen: nothing in front here");
        assert_eq!(unlock(true, true, false), (true, false));
        assert_eq!(unlock(true, false, false), (false, true), "back");
        assert_eq!(unlock(false, false, true), (false, false), "a moment without a window");
    }
}
