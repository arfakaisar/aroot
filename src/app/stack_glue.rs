//! Dock stacks: a pinned folder's newest files as a list. The folder is read and its icons are
//! loaded on a worker, from the moment the button goes down: a click nearly always finds the list
//! ready, and a slow folder (a sleeping disk, a network drive) never holds up the Dock.

use std::collections::HashSet;
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use super::*;
use crate::ui::menu::MenuIcon;

/// A worker has something for `StackState`.
pub(super) const WM_APP_STACK: u32 = WM_APP + 441;
/// Rows of the list.
const MAX_FILES: usize = 14;
/// The click waits this long for the list; then it opens without and fills in.
const WAIT: Duration = Duration::from_millis(80);
/// A list read this long ago is read again.
const FRESH: Duration = Duration::from_secs(2);

/// (Name, full path), newest first.
type Files = Vec<(String, String)>;

enum Part {
    List { job: u32, files: Files },
    Icon { job: u32, path: String, px: i32, icon: Arc<icons::Pixels> },
    /// Is this Dock path a folder?
    Folder(String, bool),
}

/// The list being read, or on screen.
struct Job {
    id: u32,
    dir: String,
    px: i32,
    at: Instant,
    files: Option<Files>,
    /// The Dock item whose list shows (its key).
    shown: Option<String>,
}

pub(super) struct StackState {
    /// The open stack's folder and the files its menu lists (menu data indexes into it).
    pub dir: String,
    pub paths: Vec<String>,
    /// List icons by (path, px): a list opened again needs no shell calls.
    pub icons: HashMap<(String, i32), Arc<icons::Pixels>>,
    /// A press on this stack's icon closed its open list: the click doesn't open it again.
    pub skip_click: Option<String>,
    job: Option<Job>,
    /// The newest job's number; a worker of an older one stops loading icons.
    newest: Arc<AtomicU32>,
    tx: Sender<Part>,
    rx: Receiver<Part>,
    /// Paths a worker is looking at (`sync_folders`).
    asking: HashSet<String>,
    /// Holds an icon's place until it is loaded.
    blank: Arc<icons::Pixels>,
}

impl Default for StackState {
    fn default() -> Self {
        let (tx, rx) = channel();
        StackState {
            dir: String::new(),
            paths: Vec::new(),
            icons: HashMap::new(),
            skip_click: None,
            job: None,
            newest: Arc::new(AtomicU32::new(0)),
            tx,
            rx,
            asking: HashSet::new(),
            blank: Arc::new(icons::Pixels { w: 1, h: 1, data: vec![0; 4], bbox: (0, 0, 1, 1), full: false }),
        }
    }
}

/// Worker: there is something in the channel (`notify` = the control window, 0 = nobody).
fn tell(notify: isize) {
    if notify != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(notify as *mut _)), WM_APP_STACK, WPARAM(0), LPARAM(0));
        }
    }
}

/// Worker: the folder, then the icons not in `have`, one by one.
fn read(job: u32, dir: &str, px: i32, have: &HashSet<String>, newest: &AtomicU32, tx: &Sender<Part>, notify: isize) {
    let files = shell::stack_entries(dir, MAX_FILES);
    let _ = tx.send(Part::List { job, files: files.clone() });
    tell(notify);
    for (_, path) in files.into_iter().filter(|f| !have.contains(&f.1)) {
        if newest.load(Ordering::Relaxed) != job {
            return;
        }
        if let Some(icon) = icons::load(&path, px) {
            let _ = tx.send(Part::Icon { job, path, px, icon: Arc::new(icon) });
            tell(notify);
        }
    }
}

/// Can `path` be a folder at all? (Programs, shortcuts and shell names never are.)
fn maybe_folder(path: &str) -> bool {
    let l = path.to_lowercase();
    !l.ends_with(".exe") && !l.ends_with(".lnk") && !l.starts_with("shell:")
}

impl StackState {
    /// Read `dir` for icons of `px`, unless that is already under way or just done.
    fn prepare(&mut self, dir: &str, px: i32, notify: HWND) {
        if self.job.as_ref().is_some_and(|j| j.dir == dir && j.px == px && (j.files.is_none() || j.at.elapsed() < FRESH)) {
            return;
        }
        let id = self.newest.fetch_add(1, Ordering::Relaxed) + 1;
        self.job = Some(Job { id, dir: dir.to_string(), px, at: Instant::now(), files: None, shown: None });
        // (Bounded.)
        if self.icons.len() > 256 {
            self.icons.clear();
        }
        let have: HashSet<String> = self.icons.keys().filter(|k| k.1 == px).map(|k| k.0.clone()).collect();
        let (dir, newest, tx, notify) = (dir.to_string(), self.newest.clone(), self.tx.clone(), notify.0 as isize);
        let _ = crate::system::spawn_com("aroot-stack", true, move || read(id, &dir, px, &have, &newest, &tx, notify));
    }

    /// Wait a moment for the list of the current job (the click is on this thread).
    fn wait(&mut self, folders: &mut HashMap<String, bool>) {
        let until = Instant::now() + WAIT;
        while self.job.as_ref().is_some_and(|j| j.files.is_none()) {
            let Ok(part) = self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) else { return };
            self.take(part, folders);
        }
    }

    /// Take a worker's answer in: (the current list came, the icon of this path came for it).
    fn take(&mut self, part: Part, folders: &mut HashMap<String, bool>) -> (bool, Option<String>) {
        match part {
            Part::List { job, files } => match self.job.as_mut().filter(|j| j.id == job) {
                Some(j) => {
                    j.files = Some(files);
                    (true, None)
                }
                None => (false, None),
            },
            Part::Icon { job, path, px, icon } => {
                self.icons.insert((path.clone(), px), icon);
                (false, self.job.as_ref().is_some_and(|j| j.id == job).then_some(path))
            }
            Part::Folder(p, dir) => {
                self.asking.remove(&p);
                folders.insert(p, dir);
                (false, None)
            }
        }
    }

    /// The rows for the current job's files.
    fn rows(&self) -> Vec<MenuItem> {
        let Some(j) = &self.job else { return Vec::new() };
        match &j.files {
            None => vec![MenuItem::new("Loading…", 0).enabled(false)],
            Some(f) if f.is_empty() => vec![MenuItem::new("No Items", 0).enabled(false)],
            Some(f) => f
                .iter()
                .enumerate()
                .map(|(k, (name, path))| {
                    let icon = self.icons.get(&(path.clone(), j.px)).unwrap_or(&self.blank);
                    MenuItem::new(name.clone(), CMD_STACK_OPEN).data(k as isize).icon(MenuIcon::Image(icon.clone()))
                })
                .collect(),
        }
    }
}

impl App {
    /// Note which dock paths are folders (stacks). Paths not seen before are looked at on a
    /// worker (one may be on a drive that sleeps or a server that is gone); until it answers they
    /// are plain items. Runs when pins are set and after rescans, never per click or drag step.
    pub(super) fn sync_folders(&mut self) {
        let paths: HashSet<String> = self
            .dock
            .items
            .iter()
            .filter_map(|it| match &it.launch {
                Launch::Path(p) => Some(p.clone()),
                _ => None,
            })
            .collect();
        self.folders.retain(|k, _| paths.contains(k));
        let mut ask: Vec<String> = Vec::new();
        for p in paths {
            if self.folders.contains_key(&p) || self.stack.asking.contains(&p) {
                continue;
            }
            if maybe_folder(&p) {
                self.stack.asking.insert(p.clone());
                ask.push(p);
            } else {
                self.folders.insert(p, false);
            }
        }
        if ask.is_empty() {
            return;
        }
        let (tx, notify) = (self.stack.tx.clone(), self.dock.fg.0 as isize);
        let _ = std::thread::Builder::new().name("aroot-folders".into()).spawn(move || {
            for p in ask {
                let dir = std::path::Path::new(&p).is_dir();
                let _ = tx.send(Part::Folder(p, dir));
                tell(notify);
            }
        });
    }

    /// Dock item `i` opens a folder (from `sync_folders`).
    pub(super) fn is_folder(&self, i: usize) -> bool {
        matches!(&self.dock.items[i].launch, Launch::Path(p) if self.folders.get(p).copied().unwrap_or(false))
    }

    /// Dock item `i` is a pinned folder (its click shows a stack list).
    pub(super) fn is_stack(&self, i: usize) -> bool {
        self.dock.items[i].kind == Kind::Pinned && self.is_folder(i)
    }

    /// The button went down on item `i`: its folder is read while it is held.
    pub(super) fn stack_prepare(&mut self, i: usize) {
        if self.game_mode || !self.is_stack(i) {
            return;
        }
        if let Launch::Path(dir) = self.dock.items[i].launch.clone() {
            let px = (16.0 * self.dock_space().1).round() as i32;
            self.stack.prepare(&dir, px, self.dock.fg);
        }
    }

    /// The list of stack `i`.
    pub(super) fn stack_menu(&mut self, i: usize) {
        self.stack_prepare(i);
        self.stack.wait(&mut self.folders);
        self.stack_show(i);
    }

    /// Show the list as far as it is known: a new menu, or in place of the open one.
    fn stack_show(&mut self, i: usize) {
        let (key, name) = (self.dock.items[i].key.clone(), self.dock.items[i].name.clone());
        let mut items = self.stack.rows();
        items.push(MenuItem::sep());
        items.push(MenuItem::new(format!("Open “{name}” in File Explorer"), CMD_STACK_FOLDER));
        let Some(j) = self.stack.job.as_mut() else { return };
        j.shown = Some(key.clone());
        self.stack.dir = j.dir.clone();
        self.stack.paths = j.files.iter().flatten().map(|f| f.1.clone()).collect();
        let gap = (10.0 * self.dock_space().1) as i32;
        let (ax, ay) = self.dock.item_anchor(i);
        self.menu_ctx = Some(MenuCtx::Item(key));
        self.show_menu(items, (ax, ay - gap), true, true);
    }

    /// The item whose list is the open menu (not another menu of the same icon).
    fn stack_open(&self) -> Option<usize> {
        let key = self.stack.job.as_ref()?.shown.as_ref()?;
        let here = self.menu.is_open()
            && matches!(&self.menu_ctx, Some(MenuCtx::Item(k)) if k == key)
            && self.menu.root.items.last().is_some_and(|it| it.cmd == CMD_STACK_FOLDER);
        if !here {
            return None;
        }
        self.dock.items.iter().position(|it| it.key == *key)
    }

    /// `WM_APP_STACK`: into the open list, when it is still that one.
    pub(super) fn stack_message(&mut self) {
        let (mut list, mut paths) = (false, Vec::new());
        while let Ok(part) = self.stack.rx.try_recv() {
            let (l, p) = self.stack.take(part, &mut self.folders);
            list |= l;
            paths.extend(p);
        }
        if !list && paths.is_empty() {
            return;
        }
        let Some(i) = self.stack_open() else { return };
        // (The rows are there already when the click found the list.)
        if list && self.menu.root.items.first().is_some_and(|it| it.cmd != CMD_STACK_OPEN) {
            self.stack_show(i);
            return;
        }
        let Some(j) = &self.stack.job else { return };
        let mut any = false;
        for (row, (_, path)) in j.files.iter().flatten().enumerate().filter(|(_, f)| paths.contains(&f.1)) {
            if let Some(icon) = self.stack.icons.get(&(path.clone(), j.px)) {
                any |= self.menu.set_icon(row, icon.clone());
            }
        }
        if any {
            self.menu.root.render(&self.gfx, &self.pal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px() -> Arc<icons::Pixels> {
        Arc::new(icons::Pixels { w: 1, h: 1, data: vec![255; 4], bbox: (0, 0, 1, 1), full: true })
    }

    #[test]
    fn the_list_fills_in_as_the_answers_come() {
        let mut s = StackState::default();
        let mut folders = HashMap::new();
        s.job = Some(Job { id: 2, dir: "C:\\d".into(), px: 16, at: Instant::now(), files: None, shown: None });
        let label = |s: &StackState, k: usize| s.rows()[k].label.clone();
        assert_eq!(label(&s, 0), "Loading…");
        assert!(!s.rows()[0].enabled);
        // An answer to an older click changes nothing.
        let old = s.take(Part::List { job: 1, files: vec![("x".into(), "C:\\x".into())] }, &mut folders);
        assert_eq!(old, (false, None));
        assert_eq!(label(&s, 0), "Loading…");
        let files: Files = vec![("a.txt".into(), "C:\\d\\a.txt".into()), ("b.txt".into(), "C:\\d\\b.txt".into())];
        assert_eq!(s.take(Part::List { job: 2, files }, &mut folders), (true, None));
        let icon = |s: &StackState, k: usize| match &s.rows()[k].icon {
            Some(MenuIcon::Image(p)) => p.clone(),
            None => panic!("no icon"),
        };
        // Every row keeps room for its icon from the start.
        assert!(Arc::ptr_eq(&icon(&s, 1), &s.blank));
        assert_eq!((s.rows()[1].cmd, s.rows()[1].data), (CMD_STACK_OPEN, 1));
        let p = px();
        let got = s.take(Part::Icon { job: 2, path: "C:\\d\\b.txt".into(), px: 16, icon: p.clone() }, &mut folders);
        assert_eq!(got, (false, Some("C:\\d\\b.txt".into())));
        assert!(Arc::ptr_eq(&icon(&s, 1), &p) && Arc::ptr_eq(&icon(&s, 0), &s.blank));
        // An icon of an older list is kept for the next one, but nothing on screen waits for it.
        assert_eq!(s.take(Part::Icon { job: 1, path: "C:\\old".into(), px: 16, icon: p }, &mut folders), (false, None));
        assert!(s.icons.contains_key(&("C:\\old".into(), 16)));
        assert_eq!(s.take(Part::List { job: 2, files: Vec::new() }, &mut folders), (true, None));
        assert_eq!(label(&s, 0), "No Items");
    }

    #[test]
    fn folders_are_told_by_the_worker() {
        assert!(maybe_folder("D:\\Photos") && maybe_folder("\\\\server\\share"));
        assert!(!maybe_folder("C:\\a.EXE") && !maybe_folder("C:\\a.lnk") && !maybe_folder("shell:AppsFolder\\x"));
        let mut s = StackState::default();
        let mut folders = HashMap::new();
        s.asking.insert("D:\\Photos".into());
        s.take(Part::Folder("D:\\Photos".into(), true), &mut folders);
        assert!(s.asking.is_empty() && folders["D:\\Photos"]);
    }

    /// The worker itself, on a folder of the test's own: half-done downloads are left out, and a
    /// list nobody waits for any more loads no icons.
    #[test]
    fn a_folder_is_read_on_the_worker() {
        let dir = std::env::temp_dir().join(format!("aroot-stack-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["one.txt", "two.txt", "half.crdownload"] {
            std::fs::write(dir.join(n), n).unwrap();
        }
        let (tx, rx) = channel();
        let newest = AtomicU32::new(8);
        read(7, &dir.to_string_lossy(), 16, &HashSet::new(), &newest, &tx, 0);
        let Ok(Part::List { job: 7, files }) = rx.try_recv() else { panic!("no list") };
        let mut names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["one.txt", "two.txt"]);
        assert!(rx.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
