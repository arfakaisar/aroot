//! Everything visible: glass, rendering, and all on-screen windows.

pub mod appearance; // contrast themes, accent colour, Reduce Motion (HIG)
pub mod apptile; // app icons on uniform squircle tiles (Dock, Spotlight, switcher), icon styles
pub mod appmenus; // the front app's menus: mirrored Win32 menu bar, app profiles, fallback
pub mod barorder; // order of the menu bar's status items (Alt + drag) and their glide
pub mod barfill; // unibody menu bar: takes the colour of maximized / snapped windows
pub mod backdrop; // Windows.UI.Composition blur behind the glass
pub mod bar; // top menu bar
pub mod capture; // Quick Capture: the glass field that writes a thought into a note
pub mod desk; // desktop widgets (small): Clock, Calendar, Month, Batteries
pub mod desktop; // shell mode: the desktop itself (wallpaper per monitor, icons, Show Desktop)
pub mod dialog; // Apple-menu dialogs: Shut Down/Restart/Log Out alert, About This PC, Force Quit
pub mod dock; // bottom dock (incl. smart hide)
pub mod dock_ghost; // the Dock's picture sliding out where it was called away from (ADR-039)
pub mod dockmark; // badge and progress bar on a Dock icon (ADR-027)
pub mod genie; // genie minimize/restore (snapshot + mesh warp)
pub mod genie_gpu; // GPU renderer for the genie (Direct3D 11 + DirectComposition)
pub mod gfx; // Direct2D/DirectWrite, palette, glass drawing
pub mod glasscard; // Settings > Appearance: the live Liquid Glass preview card
#[cfg(aroot_dev)]
pub mod glasslab; // --glass-peek: a brief on-screen check of the DWM glass
pub mod icons; // app icon extraction & caching
pub mod latest; // late results and re-sorted lists: generations, keyed rows, waiting keys
pub mod lens; // dock liquid edge: refraction band baked from the wallpaper
pub mod live; // the menu bar's live capsule: timer, music, headphones that just connected (ADR-046)
pub mod liquid; // Liquid Glass: live refraction of what is behind the glass (capture + shader)
pub mod motion; // frame pacing (compositor clock), QoS while animating, springs, profiler
pub mod menu; // glass popup menus
pub mod mission; // Mission Control: the display's windows side by side (DWM thumbnails)
pub mod notify; // notification banners and the Notification Center's list
pub mod perf; // the game stats panel (ADR-026): FPS, CPU / GPU load and temperature on the free display
pub mod panel; // Battery / Wi-Fi / Control Center panels
pub mod pour; // popups that pour out of the Dock's glass and flow back (ADR-048)
pub mod preview; // live window previews above the dock
pub mod radii; // corner radii: one source of truth (macOS 27, concentric)
pub mod settings; // the Aroot Settings window
pub mod spotlight; // Spotlight: the search window under the menu bar magnifier
pub mod tip; // tooltips of the menu bar's items
pub mod textsize; // Windows' text size (Accessibility) for menus, panels, Settings, dialogs, banners
pub mod traffic; // traffic lights: pure geometry, filter, button scan, pixels (ADR-024)
pub mod traffic_plate; // traffic light plates: one owned window per window, own threads (ADR-024)
pub mod switcher; // the app switcher (macOS Command-Tab): running apps in a glass row
pub mod welcome; // the welcome window: four steps for a new user, previewed live
pub mod widgets; // shared controls: switch, slider, segments, buttons, focus ring, spinner, text field
pub mod window; // making our own windows: the class, a hidden popup, the glass and content pair

/// Drop what the windows keep on this thread while the process is still whole: called last,
/// before `main` returns. Left to the thread-local destructors, Direct2D's factory goes only
/// after Windows has ended every other thread, and its software device then fails on its own
/// thread-pool timers (the process ended with 0xC000000D and an error report).
pub fn release() {
    dock::comp::disable();
    spotlight::release();
    capture::release();
    switcher::release();
    notify::release();
    perf::hide();
    desk::close();
    mission::release();
    gfx::release_chrome();
    welcome::close_now();
    // Last: the factories the others drew with.
    dialog::release();
}
