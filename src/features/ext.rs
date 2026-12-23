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

// ---------------------------------------------------------------- Spotlight "Ask" hook

/// An extension that answers free-text questions typed into Spotlight.
///
/// Nothing is registered in the published build: there Return with no match only shakes the
/// field. An extension registers one with [`set_asker`] (e.g. from its `startup()`); from then on:
///
/// 1. When Spotlight opens it reads [`Asker::label`] once. With a label, the field's placeholder
///    becomes "Search or Ask". The results list only real matches (no "Ask" row): when nothing
///    matched, or the text reads as a question (ends with `?`, or a question word and three or
///    more words), nothing is selected and the field's inline hint reads "— Ask <label>".
/// 2. Return then (or Tab on that hint, or Shift+Return anywhere) calls [`Asker::ask`] on the UI
///    thread with a fresh request id and the query. It must return at once (start the work elsewhere);
///    `false` = not taken, nothing changes.
/// 3. Spotlight's field then collapses into a compact status pill (about 200 ms, no overshoot)
///    with a spinner and the status line ("Working" until the first status); a longer status
///    widens it (about 170 ms, ease-out) and swaps with a short blur. With a body it grows down
///    into the answer card at the field's width (about 330 ms, the width ahead of the height,
///    the top edge fixed).
///
/// Any other long-running action can show the same pill without an asker:
/// `crate::ui::spotlight::status(text)` (any thread, again for a new text) and
/// `crate::ui::spotlight::status_done()` (the pill grows back into the field).
/// 4. The extension delivers what it has, as often as it likes, with [`answer`] (any thread:
///    a worker, or `Ext::apply` handling its own `aroot --event <kind> …`). Each call replaces
///    the card's status and body; an answer for another id (an older request, or after
///    Spotlight closed) is dropped. `done` ends the waiting look.
///
/// The card scrolls a long body; Esc grows it back into the field (the question still in it);
/// Ctrl+C copies the body. A follow-up is a new question typed into the field. In game mode Spotlight
/// is closed, so answers are dropped.
pub trait Asker: Send {
    /// The name in the hint and placeholder ("Ask <label>"); None = not asking for now.
    fn label(&self) -> Option<String>;
    /// Start answering `query` (request `id`). UI thread; must not block, and must not call
    /// [`set_asker`], [`ask_label`] or [`ask`] (the asker is locked meanwhile; [`answer`] is fine).
    fn ask(&mut self, id: u64, query: &str) -> bool;
    /// Nobody waits for the answer any more (its card closed, Spotlight closed, a game started):
    /// end the work. UI thread; must not block.
    fn cancel(&mut self) {}
}

/// What an [`Asker`] shows in Spotlight's answer card for request `id`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpotlightAnswer {
    pub id: u64,
    /// One short line ("Looking into it"); empty = keep the card's current status.
    pub status: String,
    /// The answer so far (plain text, `\n` for new lines); it replaces the previous body.
    pub body: String,
    /// The answer is complete (the card stops showing that it waits).
    pub done: bool,
}

static ASKER: std::sync::Mutex<Option<Box<dyn Asker>>> = std::sync::Mutex::new(None);

/// Register (or with None remove) the Spotlight asker.
#[cfg_attr(not(aroot_local), allow(dead_code))] // called by local extensions
pub fn set_asker(a: Option<Box<dyn Asker>>) {
    if let Ok(mut g) = ASKER.lock() {
        *g = a;
    }
}

/// The asker's row label, if one is registered and wants to be shown.
pub fn ask_label() -> Option<String> {
    ASKER.lock().ok()?.as_ref()?.label().filter(|l| !l.trim().is_empty())
}

/// Hand `query` to the asker (Spotlight, UI thread). false = no asker or not taken.
pub fn ask(id: u64, query: &str) -> bool {
    match ASKER.lock() {
        Ok(mut g) => g.as_mut().is_some_and(|a| a.ask(id, query)),
        Err(_) => false,
    }
}

/// The answer isn't wanted any more (Spotlight, UI thread).
pub fn cancel_ask() {
    if let Ok(mut g) = ASKER.lock() {
        if let Some(a) = g.as_mut() {
            a.cancel();
        }
    }
}

/// Show `a` in Spotlight's answer card (any thread; see [`Asker`]).
#[cfg_attr(not(aroot_local), allow(dead_code))] // called by local extensions
pub fn answer(a: SpotlightAnswer) {
    crate::ui::spotlight::post_answer(a);
}
