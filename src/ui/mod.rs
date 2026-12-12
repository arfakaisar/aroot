//! Everything visible: glass, rendering, and all on-screen windows.

pub mod appearance; // contrast themes, accent colour, Reduce Motion (HIG)
pub mod appmenus; // the front app's menus: mirrored Win32 menu bar, app profiles, fallback
pub mod barfill; // unibody menu bar: takes the colour of maximized / snapped windows
pub mod backdrop; // Windows.UI.Composition blur behind the glass
pub mod bar; // top menu bar
pub mod desk; // desktop widgets (small): Clock, Calendar, Month, Batteries
pub mod dialog; // Apple-menu dialogs: Shut Down/Restart/Log Out alert, About This PC, Force Quit
pub mod dock; // bottom dock (incl. smart hide)
pub mod genie; // genie minimize/restore (snapshot + mesh warp)
pub mod genie_gpu; // GPU renderer for the genie (Direct3D 11 + DirectComposition)
pub mod gfx; // Direct2D/DirectWrite, palette, glass drawing
#[cfg(aroot_dev)]
pub mod glasslab; // --glass-peek: a brief on-screen check of the DWM glass
pub mod icons; // app icon extraction & caching
pub mod lens; // dock liquid edge: refraction band baked from the wallpaper
pub mod liquid; // Liquid Glass: live refraction of what is behind the glass (capture + shader)
pub mod motion; // frame pacing (compositor clock), QoS while animating, springs, profiler
pub mod menu; // glass popup menus
pub mod panel; // Battery / Wi-Fi / Control Center panels
pub mod preview; // live window previews above the dock
pub mod settings; // the Aroot Settings window
pub mod spotlight; // Spotlight: the search window under the menu bar magnifier
pub mod traystrip; // tray overflow: a glass strip of icons under the menu bar
pub mod widgets; // shared controls: switch, slider, segments, buttons, focus ring, spinner, text field
