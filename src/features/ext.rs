//! Machine-local extensions of the workflow features. A build that finds
//! `src/features/local/mod.rs` compiles it in (`cfg(aroot_local)`, set by `build.rs`); that
//! folder is not published. Without it the stub below is used: no extra menu bar item, and a
//! project opens a terminal.
//!
//! An extension receives IPC events whose kind the public code doesn't know
//! (`aroot --event <kind> …`), may show one item in the menu bar with its own menu, and handles
//! its own commands (`CMD_EXT_BASE` and up).

/// Menu commands from here up belong to the extension.
pub const CMD_EXT_BASE: u32 = 5100;

/// The extension's menu bar item: its text and an optional coloured dot (r, g, b).
pub type BarItem = (String, Option<(f32, f32, f32)>);

#[cfg(aroot_local)]
#[path = "local/mod.rs"]
mod imp;

#[cfg(not(aroot_local))]
mod imp {
    use crate::features::projects::Project;
    use crate::features::settings::Settings;
    use crate::features::Action;
    use crate::ui::menu::MenuItem;
    use windows::Win32::Foundation::HWND;

    #[derive(Default)]
    pub struct Ext;

    impl Ext {
        /// An IPC event of an unknown kind (all its fields). true = redraw the menu bar.
        pub fn apply(&mut self, _fields: &[String], _s: &Settings, _game_mode: bool) -> bool {
            false
        }
        /// Once a minute. true = redraw.
        pub fn prune(&mut self) -> bool {
            false
        }
        /// The extension's menu bar item: text and an optional coloured dot.
        pub fn bar_item(&self, _s: &Settings) -> Option<super::BarItem> {
            None
        }
        /// The menu of that item; `projects` = the Projects submenu rows, `tail` = the common
        /// last rows (Quick Capture, Workflow Settings).
        pub fn menu(&mut self, _projects: Vec<MenuItem>, _tail: Vec<MenuItem>) -> Vec<MenuItem> {
            Vec::new()
        }
        pub fn command(&mut self, _cmd: u32, _data: usize) -> Vec<Action> {
            Vec::new()
        }
    }

    /// Command-line flags the extension handles (`args` = the flag, then the rest). Some(exit code).
    pub fn cli(_args: &[&str]) -> Option<i32> {
        None
    }
    /// Open a project the extension's way. false = not handled (a terminal opens instead).
    pub fn open_project(_p: &Project, _s: &Settings) -> bool {
        false
    }
    /// Spotlight's action label and glyph for a project, when the extension opens projects.
    pub fn project_verb() -> Option<(&'static str, char)> {
        None
    }
    /// After a window was brought to the front for the extension (`Action::FocusTab`).
    pub fn after_focus(_h: HWND, _tag: &str) {}
    /// At startup, before anything else runs.
    pub fn startup() {}
}

pub use imp::*;
