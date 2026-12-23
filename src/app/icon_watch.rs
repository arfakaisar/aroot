//! The Dock's icons follow the system: the Recycle Bin filling or emptying, apps being installed
//! or updated, a drive that arrives (`system::shellwatch`, WM_DEVICECHANGE, waking up). A burst
//! of events is one look, a moment later; what comes in during a game waits until it is gone.

use super::*;
use crate::system::shellwatch::{self, Change, Watch};

/// Once a burst of shell events settled (one shot).
pub(super) const TIMER_ICON_WATCH: usize = 341;
const SETTLE_MS: u32 = 600;
/// Icon events that go on and on (some apps announce one after another): a look this often.
const STREAM: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(super) struct IconWatch {
    watch: Option<Watch>,
    /// When TIMER_ICON_WATCH fires: events that come meanwhile join it.
    due: Option<Instant>,
    /// The last look.
    looked: Option<Instant>,
    /// Before this `todo.retry` waits: the drive isn't there yet.
    retry_due: Option<Instant>,
    todo: Todo,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
struct Todo {
    /// Is the Recycle Bin empty?
    trash: bool,
    /// Look at the files behind the icons.
    files: bool,
    /// ... and load those again that can't be told by a file.
    apps: bool,
    /// Icons and folders that weren't there may be now.
    retry: bool,
}

impl Todo {
    fn note(&mut self, c: Change) {
        match c {
            Change::Trash => self.trash = true,
            // (The Recycle Bin has two icons: a change of its picture comes as this one too.)
            Change::Icon => (self.trash, self.files) = (true, true),
            Change::Apps => (self.files, self.apps) = (true, true),
        }
    }

    /// What this look does. `early`: another event brought it on, the retry waits on.
    fn take(&mut self, early: bool) -> Todo {
        let mut t = std::mem::take(self);
        self.retry = t.retry && early;
        t.retry &= !early;
        t
    }
}

/// How long an event waits for its look: a burst settles, a stream of icon events (`calm` since
/// the last look) is seen every `STREAM`. The Recycle Bin always follows soon.
fn settle(c: Change, calm: Option<Duration>) -> u32 {
    match (c, calm) {
        (Change::Icon, Some(t)) if t < STREAM => ((STREAM - t).as_millis() as u32).max(SETTLE_MS),
        _ => SETTLE_MS,
    }
}

impl App {
    pub(super) fn watch_icons(&mut self) {
        let w = Watch::start(self.dock.fg);
        self.dock.trash_watched = w.trash();
        self.icon_watch.watch = Some(w);
    }

    /// Explorer, which passes these events on, started again: a new registration, and one look at
    /// what was missed.
    pub(super) fn rewatch_icons(&mut self) {
        self.unwatch_icons();
        self.watch_icons();
        self.icon_watch.todo.note(Change::Icon);
        self.arm_icon_watch(SETTLE_MS);
    }

    pub(super) fn unwatch_icons(&mut self) {
        self.icon_watch.watch = None;
    }

    /// `shellwatch::WM_APP_SHELLWATCH` (also during a game: the message has to be taken).
    pub(super) fn shell_changed(&mut self, wp: WPARAM, lp: LPARAM) {
        if let Some(c) = shellwatch::change(wp, lp) {
            self.icon_watch.todo.note(c);
            self.arm_icon_watch(settle(c, self.icon_watch.looked.map(|t| t.elapsed())));
        }
    }

    /// A drive arrived or the PC woke up: what couldn't be loaded is tried again.
    pub(super) fn retry_icons(&mut self, ms: u32) {
        self.icon_watch.todo.retry = true;
        let due = Instant::now() + Duration::from_millis(ms as u64);
        self.icon_watch.retry_due = self.icon_watch.retry_due.max(Some(due));
        self.arm_icon_watch(ms);
    }

    fn arm_icon_watch(&mut self, ms: u32) {
        let due = Instant::now() + Duration::from_millis(ms as u64);
        if self.game_mode || self.icon_watch.due.is_some_and(|d| d <= due) {
            return;
        }
        self.icon_watch.due = Some(due);
        self.one_shot(TIMER_ICON_WATCH, ms);
    }

    /// The game is gone: what came in meanwhile.
    pub(super) fn icons_catch_up(&mut self) {
        if self.icon_watch.todo != Todo::default() {
            self.arm_icon_watch(SETTLE_MS);
        }
    }

    pub(super) fn on_icon_watch(&mut self) {
        self.kill(TIMER_ICON_WATCH);
        self.icon_watch.due = None;
        if self.game_mode {
            return;
        }
        let now = Instant::now();
        self.icon_watch.looked = Some(now);
        // (A timer that comes a little early is no other event.)
        let left = self.icon_watch.retry_due.map_or(Duration::ZERO, |d| d.saturating_duration_since(now));
        let early = left > Duration::from_millis(50);
        let t = self.icon_watch.todo.take(early);
        if self.icon_watch.todo.retry {
            self.arm_icon_watch(left.as_millis() as u32);
        } else {
            self.icon_watch.retry_due = None;
        }
        if t.trash {
            self.dock.refresh_trash(true);
        }
        if t.retry {
            self.dock.retry_icons();
            // A pinned path that was no folder: its drive may be here now.
            self.folders.retain(|_, dir| *dir);
            self.sync_folders();
        }
        if t.apps {
            self.dock.icons_changed();
        } else if t.files || t.retry {
            self.dock.check_icons(true);
        }
        if t.apps || t.files {
            crate::ui::switcher::icons_changed();
        }
        // (The render asks for the icons; it sends nothing when nothing changed.)
        if t.apps || t.retry {
            self.render_dock();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_of_icon_events_is_seen_now_and_then() {
        let ms = Duration::from_millis;
        assert_eq!(settle(Change::Icon, None), SETTLE_MS);
        assert_eq!(settle(Change::Icon, Some(ms(5000))), SETTLE_MS);
        assert_eq!(settle(Change::Icon, Some(ms(1000))), 2000);
        assert_eq!(settle(Change::Icon, Some(ms(2900))), SETTLE_MS);
        // The Recycle Bin and an installed app don't wait for it.
        assert_eq!(settle(Change::Trash, Some(ms(100))), SETTLE_MS);
        assert_eq!(settle(Change::Apps, Some(ms(100))), SETTLE_MS);
    }

    #[test]
    fn events_add_up() {
        let mut t = Todo::default();
        t.note(Change::Trash);
        assert_eq!(t, Todo { trash: true, ..Default::default() });
        t.note(Change::Icon);
        assert!(t.trash && t.files && !t.apps && !t.retry);
        t.note(Change::Apps);
        assert_eq!(t, Todo { trash: true, files: true, apps: true, retry: false });
    }

    #[test]
    fn a_retry_waits_for_its_own_time() {
        // Woken up, and an icon event before the drive is back.
        let mut t = Todo { retry: true, ..Default::default() };
        t.note(Change::Icon);
        assert_eq!(t.take(true), Todo { trash: true, files: true, ..Default::default() });
        assert_eq!(t, Todo { retry: true, ..Default::default() });
        assert_eq!(t.take(false), Todo { retry: true, ..Default::default() });
        assert_eq!(t, Todo::default());
        // Nothing to try again: nothing waits.
        let mut t = Todo { files: true, ..Default::default() };
        assert_eq!(t.take(true), Todo { files: true, ..Default::default() });
        assert_eq!(t, Todo::default());
    }
}
