//! The open tasks (`- [ ] …`) of a Markdown note, for the Reminders widget, and ticking one.
//!
//! A note is read on its own small thread, once when a widget starts to show it and then when
//! Windows says something in its folder changed: nothing polls. The thread ends with the last
//! widget on screen that shows the note.
//!
//! Ticking changes one byte, in place. The note is opened so that nobody else can write meanwhile,
//! read again, and the task has to be there still as it was shown (one that can't be told from
//! another is not ticked). Then the space in its box becomes an `x`: there is no moment at which
//! the note is gone, half written or of another length, whatever fails, no second file that a
//! synced folder would pick up, and links (symbolic and hard), attributes and permissions stay.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, ERROR_SHARING_VIOLATION, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::today::plain;
use crate::util::log;

/// Who is told: window, message, wParam (lParam 1 = a task could not be ticked).
pub type Target = (isize, u32, usize);

/// A note is not bigger than this.
const FILE_MAX: u64 = 4 * 1024 * 1024;
/// Open tasks kept (a widget shows a few and counts the rest).
const TASKS_MAX: usize = 2000;
/// Changes within this long are taken together (an editor writes in several steps) ...
const SETTLE_MS: u32 = 250;
/// ... longer while other files of the folder keep changing.
const SETTLE_MAX_MS: u32 = 4000;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Task {
    /// Without Markdown.
    pub text: String,
    /// Where it is in the note: the line's number (from 0) and the whole line.
    line: usize,
    raw: String,
    /// No other task of the note, open or done, says the same.
    only: bool,
}

impl Task {
    /// For the gallery's preview (no note).
    pub fn sample(text: &str, line: usize) -> Task {
        Task { text: text.into(), line, raw: text.into(), only: true }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum State {
    /// Not read yet.
    #[default]
    Loading,
    Ok,
    /// The note is not there.
    Missing,
    /// It is there but can't be read (in use, no permission, not text, too big).
    Unreadable,
}

/// A note's tasks as last read.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct List {
    pub state: State,
    pub open: Vec<Task>,
    /// Ticked ones.
    pub done: usize,
    /// Which text of the note this is (`fingerprint`).
    pub note: u64,
}

// ---------------------------------------------------------------- the note's text

#[derive(Clone, Copy, PartialEq, Debug)]
enum Encoding {
    /// With this many bytes of byte order mark.
    Utf8(usize),
    Utf16Le,
    Utf16Be,
}

/// A note's text and how it is stored; None = not text (a broken character too: its place
/// could not be told exactly).
fn decode(b: &[u8]) -> Option<(String, Encoding)> {
    let wide = |b: &[u8], f: fn([u8; 2]) -> u16| {
        let (pairs, rest) = b.as_chunks::<2>();
        rest.is_empty().then(|| pairs.iter().map(|p| f(*p)).collect::<Vec<u16>>()).and_then(|v| String::from_utf16(&v).ok())
    };
    match b {
        [0xFF, 0xFE, rest @ ..] => Some((wide(rest, u16::from_le_bytes)?, Encoding::Utf16Le)),
        [0xFE, 0xFF, rest @ ..] => Some((wide(rest, u16::from_be_bytes)?, Encoding::Utf16Be)),
        [0xEF, 0xBB, 0xBF, rest @ ..] => Some((std::str::from_utf8(rest).ok()?.to_string(), Encoding::Utf8(3))),
        _ => Some((std::str::from_utf8(b).ok()?.to_string(), Encoding::Utf8(0))),
    }
}

/// The lines of `t` with where each starts, without their ends (\n, \r\n).
fn lines(t: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    t.split_inclusive('\n').map(move |l| {
        let start = at;
        at += l.len();
        (start, l.strip_suffix('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).unwrap_or(l))
    })
}

/// A task line (`- [ ] text`, also `*`, `+`, `1.`, indented): where the box's mark is in the
/// line, the mark, and the text.
fn task(line: &str) -> Option<(usize, char, &str)> {
    let t = line.trim_start_matches([' ', '\t']);
    let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    let bullet = match t.as_bytes().get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => 1,
        b'.' | b')' if digits > 0 => digits + 1,
        _ => return None,
    };
    let rest = &t[bullet..];
    let boxed = rest.trim_start_matches([' ', '\t']);
    if boxed.len() == rest.len() {
        return None;
    }
    let mark = boxed.strip_prefix('[')?.chars().next()?;
    let text = boxed[1 + mark.len_utf8()..].strip_prefix(']')?;
    if !text.is_empty() && !text.starts_with([' ', '\t']) {
        return None;
    }
    Some((line.len() - boxed.len() + 1, mark, text.trim()))
}

/// A task's text as people read it.
fn shown(text: &str) -> String {
    let t = plain(text).replace("==", "").replace("~~", "").replace('`', "");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The column after the white space at the start of `s`, which begins in column `at` (tabs end at
/// every fourth), and what follows.
fn indent(s: &str, at: usize) -> (usize, &str) {
    let rest = s.trim_start_matches([' ', '\t']);
    let col = s[..s.len() - rest.len()].chars().fold(at, |c, w| if w == '\t' { c + 4 - c % 4 } else { c + 1 });
    (col, rest)
}

/// Length of a list item's marker (`-`, `*`, `+`, `1.`, `1)`) at the start of `s`.
fn marker(s: &str) -> Option<usize> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    match s.as_bytes().get(digits)? {
        b'-' | b'*' | b'+' if digits == 0 => Some(1),
        b'.' | b')' if (1..=9).contains(&digits) => Some(digits + 1),
        _ => None,
    }
}

/// A code fence at the start of `s`: its character, how many of them, what follows.
fn fence(s: &str) -> Option<(char, usize, &str)> {
    let c = s.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = s.trim_start_matches(c);
    let n = s.len() - rest.len();
    (n >= 3).then_some((c, n, rest))
}

/// Which lines are a fenced code block (CommonMark): an example, not a task.
#[derive(Default)]
struct Code {
    /// Where the text of the list items around this line begins (columns): a fence counts its
    /// indentation from there.
    items: Vec<usize>,
    /// The open fence: its character and length, and where its list item's text begins.
    open: Option<(char, usize, usize)>,
}

impl Code {
    /// `line`, the next one, is in a code block or one of its fences.
    fn line(&mut self, line: &str) -> bool {
        let (mut col, mut s) = indent(line, 0);
        if s.is_empty() {
            return self.open.is_some();
        }
        if let Some((c, n, base)) = self.open {
            if col >= base {
                // It ends with as many of its character at least, and nothing after them.
                if col - base <= 3 && fence(s).is_some_and(|(c2, n2, rest)| c2 == c && n2 >= n && rest.trim().is_empty()) {
                    self.open = None;
                }
                return true;
            }
            // Left of its list item: that ended, and the block with it.
            self.open = None;
        }
        while self.items.last().is_some_and(|b| *b > col) {
            self.items.pop();
        }
        loop {
            let base = self.items.last().copied().unwrap_or(0);
            if col - base > 3 {
                return false;
            }
            // (Backticks after the first ones: code inside a line.)
            if let Some((c, n, _)) = fence(s).filter(|(c, _, info)| *c == '~' || !info.contains('`')) {
                self.open = Some((c, n, base));
                return true;
            }
            let Some(m) = marker(s) else { return false };
            let end = col + m;
            let (text, rest) = indent(&s[m..], end);
            if rest.is_empty() {
                self.items.push(end + 1);
                return false;
            }
            if text == end {
                return false;
            }
            self.items.push(if text - end > 4 { end + 1 } else { text });
            (col, s) = (text, rest);
        }
    }
}

/// A task line of a note.
struct Line<'a> {
    /// The line's number and the whole line.
    n: usize,
    raw: &'a str,
    /// Where its box's mark is in the note, and the mark.
    at: usize,
    mark: char,
    text: &'a str,
}

fn task_lines(t: &str) -> Vec<Line<'_>> {
    let mut code = Code::default();
    let mut out = Vec::new();
    for (n, (start, raw)) in lines(t).enumerate() {
        if code.line(raw) {
            continue;
        }
        if let Some((at, mark, text)) = task(raw) {
            out.push(Line { n, raw, at: start + at, mark, text });
        }
    }
    out
}

fn parse(t: &str) -> List {
    let all = task_lines(t);
    let mut says: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    for l in &all {
        *says.entry(l.text).or_default() += 1;
    }
    let mut out = List { state: State::Ok, ..Default::default() };
    for l in &all {
        match l.mark {
            ' ' => {
                let text = shown(l.text);
                // `- [ ]` with nothing after it is a place to write, not a task.
                if !text.is_empty() && out.open.len() < TASKS_MAX {
                    out.open.push(Task { text, line: l.n, raw: l.raw.to_string(), only: says[l.text] == 1 });
                }
            }
            'x' | 'X' => out.done += 1,
            _ => {}
        }
    }
    out
}

/// Tells one content of a note from another.
fn fingerprint(b: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    b.hash(&mut h);
    h.finish()
}

/// The byte of `b` that ticks `t`, which was shown from the text with the fingerprint `note`;
/// None = it is not there any more (done, changed), or which one it is can't be told.
fn place_of(b: &[u8], t: &Task, note: u64) -> Option<usize> {
    let (text, enc) = decode(b)?;
    let all = task_lines(&text);
    let l = if fingerprint(b) == note {
        all.iter().find(|l| l.n == t.line)?
    } else {
        // The note changed since: only a task that said something of its own then and does now.
        let want = task(&t.raw)?.2;
        let mut same = all.iter().filter(|l| l.text == want);
        match (t.only, same.next(), same.next()) {
            (true, Some(l), None) => l,
            _ => return None,
        }
    };
    if l.raw != t.raw || l.mark != ' ' {
        return None;
    }
    let place = match enc {
        Encoding::Utf8(bom) => bom + l.at,
        Encoding::Utf16Le => 2 + 2 * text[..l.at].encode_utf16().count(),
        Encoding::Utf16Be => 3 + 2 * text[..l.at].encode_utf16().count(),
    };
    (b.get(place) == Some(&b' ')).then_some(place)
}

// ---------------------------------------------------------------- the file

fn read_bytes(p: &Path) -> std::io::Result<Vec<u8>> {
    if std::fs::metadata(p)?.len() > FILE_MAX {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "too big for a note"));
    }
    std::fs::read(p)
}

fn read(p: &Path) -> List {
    match read_bytes(p) {
        Ok(b) => match decode(&b) {
            Some((t, _)) => List { note: fingerprint(&b), ..parse(&t) },
            None => List { state: State::Unreadable, ..Default::default() },
        },
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => List { state: State::Missing, ..Default::default() },
        Err(_) => List { state: State::Unreadable, ..Default::default() },
    }
}

/// Tick `t` in the open note `f`: one byte is written and the note read back. If that went wrong
/// in any way the byte is put back, and the note is what it was.
fn tick_in(f: &mut (impl Read + Write + Seek), t: &Task, note: u64) -> Result<(), String> {
    fn all(f: &mut (impl Read + Seek)) -> std::io::Result<Vec<u8>> {
        let mut b = Vec::new();
        f.seek(SeekFrom::Start(0))?;
        f.take(FILE_MAX + 1).read_to_end(&mut b)?;
        Ok(b)
    }
    fn put(f: &mut (impl Write + Seek), at: usize, b: u8) -> std::io::Result<()> {
        f.seek(SeekFrom::Start(at as u64))?;
        f.write_all(&[b])?;
        f.flush()
    }
    let mut want = all(f).map_err(|e| e.to_string())?;
    if want.len() as u64 > FILE_MAX {
        return Err("too big for a note".into());
    }
    let at = place_of(&want, t, note).ok_or("it is not there any more, or can't be told from another")?;
    want[at] = b'x';
    let why = match put(f, at, b'x').and_then(|_| all(f)) {
        Ok(now) if now == want => return Ok(()),
        Ok(_) => "the note does not read back as written".to_string(),
        Err(e) => e.to_string(),
    };
    put(f, at, b' ').map_err(|e| format!("{why}; not put back: {e}"))?;
    Err(why)
}

fn tick_now(p: &Path, t: &Task, note: u64) -> Result<(), String> {
    let mut tries = 0;
    let mut f = loop {
        // Others may read it meanwhile, not write, move or delete it. (A symbolic link leads to
        // the note itself.)
        match std::fs::OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ.0).open(p) {
            Ok(f) => break f,
            // Somebody has it open right now (an editor saving, a sync program): again, shortly.
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) && tries < 3 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    tick_in(&mut f, t, note)
}

/// Tick `t` in `file`, on a worker (one after the other); `note` = the `List::note` it was shown
/// with. It goes from the list when the note's change is seen; if it can't be ticked the note is
/// read again and `to` is told.
pub fn tick(file: &str, t: &Task, note: u64, to: Target) {
    static WORK: crate::system::Serial = crate::system::Serial::new("aroot-tick", false);
    let (file, t) = (file.to_string(), t.clone());
    WORK.run(move || {
        let r = tick_now(Path::new(&file), &t, note);
        // (Also when it worked: some shares never tell of a change.)
        wake();
        if let Err(e) = r {
            log(&format!("reminders: a task was not ticked: {e}"));
            if let Ok(mut f) = FAILED.lock() {
                f.push((file, t));
            }
            post(to, 1);
        }
    });
}

/// Tasks `tick` could not tick, until they are asked for: (note, task).
static FAILED: Mutex<Vec<(String, Task)>> = Mutex::new(Vec::new());

pub fn take_failed() -> Vec<(String, Task)> {
    FAILED.lock().map(|mut f| std::mem::take(&mut *f)).unwrap_or_default()
}

// ---------------------------------------------------------------- watching

fn post((hwnd, msg, wp): Target, lp: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(wp), LPARAM(lp));
    }
}

/// An event, closed with its last user.
struct Event(isize);

impl Event {
    fn new(manual: bool) -> Option<Event> {
        unsafe { CreateEventW(None, manual, false, None) }.ok().map(|h| Event(h.0 as isize))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut _)
    }

    fn set(&self) {
        unsafe {
            let _ = SetEvent(self.handle());
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle());
        }
    }
}

/// A note being watched.
struct Watch {
    file: String,
    list: Arc<List>,
    /// Ends the thread; look at the note again.
    stop: Arc<Event>,
    wake: Arc<Event>,
}

static WATCHES: Mutex<Vec<Watch>> = Mutex::new(Vec::new());

fn watches() -> std::sync::MutexGuard<'static, Vec<Watch>> {
    WATCHES.lock().unwrap_or_else(|e| e.into_inner())
}

/// The notes the widgets on screen show: new ones are read and watched, the others let go.
/// `to` hears of every reading.
pub fn watch(files: &[String], to: Target) {
    let mut w = watches();
    w.retain(|x| {
        let on = files.contains(&x.file);
        if !on {
            // (Not waited for: it may be reading from a slow disk.)
            x.stop.set();
        }
        on
    });
    for f in files {
        if w.iter().any(|x| x.file == *f) {
            continue;
        }
        let (Some(stop), Some(wake)) = (Event::new(true), Event::new(false)) else { continue };
        let x = Watch { file: f.clone(), list: Arc::default(), stop: Arc::new(stop), wake: Arc::new(wake) };
        let (file, stop, wake) = (f.clone(), x.stop.clone(), x.wake.clone());
        match std::thread::Builder::new().name("aroot-tasks".into()).spawn(move || run(&file, &stop, &wake, to)) {
            Ok(_) => w.push(x),
            Err(e) => log(&format!("reminders: cannot watch the note ({e})")),
        }
    }
}

/// A watched note's tasks as last read.
pub fn latest(file: &str) -> Arc<List> {
    watches().iter().find(|w| w.file == file).map(|w| w.list.clone()).unwrap_or_default()
}

/// Look at the watched notes again: a drive or a share may be back (after sleep, when one came or
/// the network did, when the widget is clicked).
pub fn wake() {
    for w in watches().iter() {
        w.wake.set();
    }
}

/// What tells a changed file from the same one.
fn stamp(p: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (m.last_write_time(), m.file_size()))
}

fn run(file: &str, stop: &Arc<Event>, wake: &Event, to: Target) {
    let path = PathBuf::from(file);
    let dir = path.parent().map(|d| HSTRING::from(d.as_os_str())).unwrap_or_default();
    let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_SIZE;
    // The folder's watch, from before the note is read: no change falls between the two.
    let start = || unsafe { FindFirstChangeNotificationW(&dir, false, filter) }.ok().filter(|h| !h.is_invalid());
    let mut change = start();
    let mut seen = None;
    let mut force = true;
    let mut settle = SETTLE_MS;
    loop {
        let now = stamp(&path);
        if force || now != seen || now.is_none() {
            let list = read(&path);
            // In use right now: looked at again with its next change.
            seen = now.filter(|_| list.state != State::Unreadable);
            settle = SETTLE_MS;
            let mut w = watches();
            // Only this thread's own entry (the note may be watched anew meanwhile).
            let Some(x) = w.iter_mut().find(|x| Arc::ptr_eq(&x.stop, stop)) else { break };
            let news = force || *x.list != list;
            x.list = Arc::new(list);
            drop(w);
            if news {
                post(to, 0);
            }
        } else {
            settle = (settle * 2).min(SETTLE_MAX_MS);
        }
        force = false;
        let t0 = Instant::now();
        let mut all = vec![stop.handle(), wake.handle()];
        all.extend(change);
        match unsafe { WaitForMultipleObjects(&all, false, INFINITE) }.0.wrapping_sub(WAIT_OBJECT_0.0) {
            1 => {
                force = true;
                if change.is_none() {
                    change = start();
                }
            }
            2 => {
                if t0.elapsed() > Duration::from_secs(10) {
                    settle = SETTLE_MS;
                }
                if unsafe { WaitForSingleObject(stop.handle(), settle) } == WAIT_OBJECT_0 {
                    break;
                }
                if let Some(h) = change {
                    // Armed again before the note is read. A folder that is gone can't be: its
                    // handle would stay signalled, so it goes until the next `wake`.
                    if unsafe { FindNextChangeNotification(h) }.is_err() {
                        unsafe {
                            let _ = FindCloseChangeNotification(h);
                        }
                        change = None;
                    }
                }
            }
            _ => break,
        }
    }
    if let Some(h) = change {
        unsafe {
            let _ = FindCloseChangeNotification(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "# To do\r\n- [ ] Buy **milk**\r\n- [x] Post the letter\r\n\t* [ ] See [[Trip|the trip]] `now`\r\n```\r\n- [ ] an example\r\n```\r\n1. [ ] First\r\n- [ ]\r\n- [ ] \r\n-[ ] no\r\n- [link](x)\r\n- [-] dropped\r\n- [X] Done too";

    fn texts(l: &List) -> Vec<&str> {
        l.open.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn open_tasks_of_a_note() {
        let l = parse(NOTE);
        assert_eq!(texts(&l), ["Buy milk", "See the trip now", "First"]);
        assert_eq!((l.open[1].line, l.done, l.state), (3, 2, State::Ok));
        assert_eq!(parse(""), List { state: State::Ok, ..Default::default() });
    }

    /// `b` with `t` ticked.
    fn ticked(b: &[u8], t: &Task, note: u64) -> Option<Vec<u8>> {
        let mut out = b.to_vec();
        out[place_of(b, t, note)?] = b'x';
        Some(out)
    }

    #[test]
    fn code_blocks_are_examples() {
        let open = |t: &str| parse(t).open.iter().map(|t| t.text.clone()).collect::<String>();
        // Ends with the same character, as many at least, and nothing after them.
        assert_eq!(open("````\n- [ ] a\n```\n- [ ] b\n~~~~\n- [ ] c\n```` x\n- [ ] d\n`````  \n- [ ] e"), "e");
        assert_eq!(open("~~~ a`b\n- [ ] a\n```\n~~~\n- [ ] b"), "b");
        // Three spaces at most, at either end.
        assert_eq!(open("   ```\n- [ ] a\n    ```\n- [ ] b\n  ```\n- [ ] c"), "c");
        assert_eq!(open("text\n    ```\n- [ ] a"), "a");
        // Two are no fence; with a backtick after them it is code inside a line.
        assert_eq!(open("``\n- [ ] a\n``` x ``` y\n- [ ] b\n```x`\n- [ ] c"), "abc");
        // Never closed: to the end.
        assert_eq!(open("- [ ] a\n```md\n- [ ] b\n"), "a");
        // In a list item the indentation counts from its text, and the block ends with the item.
        assert_eq!(open("- [ ] a\n  ```\n  - [ ] b\n  ```\n- [ ] c\n\t- [ ] d\n\t  ~~~\n\t  - [ ] e\n\n- [ ] f"), "acdf");
        assert_eq!(open("1. ```\n   - [ ] a\n   ```\n2. [ ] b"), "b");
    }

    #[test]
    fn a_tick_changes_one_character() {
        let l = parse(NOTE);
        let out = String::from_utf8(ticked(NOTE.as_bytes(), &l.open[1], 0).unwrap()).unwrap();
        assert_eq!(out, NOTE.replace("* [ ] See", "* [x] See"));
        assert_eq!(texts(&parse(&out)), ["Buy milk", "First"]);
        // Already ticked.
        assert_eq!(ticked(out.as_bytes(), &l.open[1], 0), None);
    }

    #[test]
    fn a_tick_finds_a_moved_task_and_only_that() {
        let l = parse(NOTE);
        let moved = NOTE.replace("# To do\r\n", "# To do\r\nA new line\r\n");
        assert_eq!(ticked(moved.as_bytes(), &l.open[0], 0).unwrap(), moved.replace("- [ ] Buy", "- [x] Buy").into_bytes());
        for now in [
            // Twice in the note now, also where it was; reworded; done, and written anew below.
            format!("{NOTE}\r\n- [ ] Buy **milk**"),
            NOTE.replace("milk", "bread"),
            format!("{}\r\n- [ ] Buy **milk**", NOTE.replace("- [ ] Buy", "- [x] Buy")),
            // Only an example says it now.
            NOTE.replace("- [ ] Buy **milk**", "").replace("an example", "Buy **milk**"),
        ] {
            assert_eq!(ticked(now.as_bytes(), &l.open[0], 0), None, "{now}");
        }
    }

    #[test]
    fn twins_are_ticked_only_where_they_were_seen() {
        let t = "- [ ] Call\n- [ ] Pay\n- [ ] Call\n";
        let (l, note) = (parse(t), fingerprint(t.as_bytes()));
        assert_eq!(l.open.iter().map(|t| t.only).collect::<Vec<_>>(), [false, true, false]);
        // The note is what was shown: the one clicked.
        assert_eq!(ticked(t.as_bytes(), &l.open[2], note).unwrap(), b"- [ ] Call\n- [ ] Pay\n- [x] Call\n");
        // It is not: which of them it was can't be told, not even with one left or with one of
        // them on the old line.
        for now in ["- [ ] Pay\n- [ ] Call\n", "- [ ] Call\n- [ ] Pay\n- [ ] Call\nx\n", "- [ ] Call\n- [ ] Call\n- [ ] Pay\n"] {
            assert!(l.open.iter().filter(|t| !t.only).all(|t| ticked(now.as_bytes(), t, note).is_none()), "{now}");
        }
    }

    #[test]
    fn encodings_stay() {
        let t = "- [ ] caf\u{e9} \u{1F600}\n- [ ] two\n";
        let done = t.replace("[ ] two", "[x] two");
        let wide = |t: &str, f: fn(u16) -> [u8; 2], bom: [u8; 2]| bom.into_iter().chain(t.encode_utf16().flat_map(f)).collect::<Vec<u8>>();
        let bom8 = |t: &str| [&[0xEF, 0xBB, 0xBF], t.as_bytes()].concat();
        let cases = [
            (t.as_bytes().to_vec(), done.as_bytes().to_vec()),
            (bom8(t), bom8(&done)),
            (wide(t, u16::to_le_bytes, [0xFF, 0xFE]), wide(&done, u16::to_le_bytes, [0xFF, 0xFE])),
            (wide(t, u16::to_be_bytes, [0xFE, 0xFF]), wide(&done, u16::to_be_bytes, [0xFE, 0xFF])),
        ];
        for (b, want) in cases {
            let l = parse(&decode(&b).unwrap().0);
            assert_eq!(texts(&l), ["caf\u{e9} \u{1F600}", "two"]);
            assert_eq!(ticked(&b, &l.open[1], 0).unwrap(), want);
        }
        // Not UTF-8 (an old code page) and half a UTF-16 character: not touched.
        assert!(decode(b"- [ ] caf\xe9").is_none() && decode(&[0xFF, 0xFE, 0x41]).is_none());
    }

    /// A folder for one test, with a note in it.
    fn folder(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("aroot-tasks-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("To do, 2026.md");
        std::fs::write(&p, NOTE).unwrap();
        (dir, p)
    }

    fn files(dir: &Path) -> usize {
        std::fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn a_tick_on_disk() {
        let (dir, p) = folder("disk");
        let l = read(&p);
        tick_now(&p, &l.open[0], l.note).unwrap();
        let done = NOTE.replace("- [ ] Buy", "- [x] Buy");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), done);
        // The same one again: it is done, nothing is written.
        assert!(tick_now(&p, &l.open[0], l.note).is_err());
        assert_eq!((std::fs::read_to_string(&p).unwrap(), files(&dir)), (done, 1));
        std::fs::remove_file(&p).unwrap();
        assert_eq!(read(&p).state, State::Missing);
        // A note that is gone isn't made anew.
        assert!(tick_now(&p, &l.open[0], l.note).is_err() && files(&dir) == 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_note_in_use_or_read_only_stays() {
        let (dir, p) = folder("held");
        let l = read(&p);
        let open = |share: u32| std::fs::OpenOptions::new().read(true).share_mode(share).open(&p).unwrap();
        // Held by somebody who lets nobody write.
        let held = open(FILE_SHARE_READ.0);
        assert!(tick_now(&p, &l.open[0], l.note).is_err());
        drop(held);
        // Read-only.
        let attributes = |a: FILE_FLAGS_AND_ATTRIBUTES| unsafe { SetFileAttributesW(&HSTRING::from(p.as_os_str()), a) }.unwrap();
        attributes(FILE_ATTRIBUTE_READONLY);
        assert!(tick_now(&p, &l.open[0], l.note).is_err());
        assert!(std::fs::metadata(&p).unwrap().permissions().readonly());
        attributes(FILE_ATTRIBUTE_NORMAL);
        assert_eq!((std::fs::read_to_string(&p).unwrap().as_str(), files(&dir)), (NOTE, 1));
        // Held by somebody who only doesn't let it be deleted or renamed: that isn't needed.
        let held = open(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0);
        tick_now(&p, &l.open[0], l.note).unwrap();
        drop(held);
        assert_eq!((std::fs::read_to_string(&p).unwrap(), files(&dir)), (NOTE.replace("- [ ] Buy", "- [x] Buy"), 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hard_link_stays_one() {
        let (dir, p) = folder("link");
        let other = dir.join("The same note.md");
        std::fs::hard_link(&p, &other).unwrap();
        let l = read(&p);
        tick_now(&p, &l.open[0], l.note).unwrap();
        let done = NOTE.replace("- [ ] Buy", "- [x] Buy");
        assert_eq!((std::fs::read_to_string(&other).unwrap(), files(&dir)), (done, 2));
        // Still one file: written through the one name, read through the other.
        std::fs::write(&p, "x").unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "x");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A note on a disk that fails.
    struct Bad {
        f: std::io::Cursor<Vec<u8>>,
        /// Which writes fail, and how many there were.
        writes: std::ops::Range<u32>,
        wrote: u32,
        /// A write that fails has written all the same.
        through: bool,
        /// After the first write: reading fails, or brings something else.
        unread: bool,
        garbled: bool,
    }

    impl Bad {
        fn new() -> Bad {
            Bad { f: std::io::Cursor::new(NOTE.into()), writes: 0..0, wrote: 0, through: false, unread: false, garbled: false }
        }
    }

    impl Read for Bad {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            if self.unread && self.wrote == 1 {
                return Err(std::io::Error::other("bad disk"));
            }
            let n = self.f.read(b)?;
            if self.garbled && self.wrote == 1 && n > 0 {
                b[n - 1] ^= 1;
            }
            Ok(n)
        }
    }

    impl Write for Bad {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let bad = self.writes.contains(&self.wrote);
            self.wrote += 1;
            if !bad || self.through {
                self.f.write_all(b)?;
            }
            if bad {
                Err(std::io::Error::other("disk full"))
            } else {
                Ok(b.len())
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Seek for Bad {
        fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
            self.f.seek(to)
        }
    }

    #[test]
    fn whatever_fails_the_note_stays() {
        let l = parse(NOTE);
        let run = |mut b: Bad| (tick_in(&mut b, &l.open[0], 0), String::from_utf8(b.f.into_inner()).unwrap());
        let done = NOTE.replace("- [ ] Buy", "- [x] Buy");
        assert_eq!(run(Bad::new()), (Ok(()), done.clone()));
        let cases = [
            Bad { writes: 0..1, ..Bad::new() },
            Bad { writes: 0..1, through: true, ..Bad::new() },
            Bad { unread: true, ..Bad::new() },
            Bad { garbled: true, ..Bad::new() },
            // Nothing can be written any more.
            Bad { writes: 0..9, ..Bad::new() },
        ];
        for b in cases {
            let (r, now) = run(b);
            assert!(r.is_err());
            assert_eq!(now, NOTE);
        }
        // The worst there is: written, can't be read back, can't be put back. One mark differs.
        let (r, now) = run(Bad { writes: 1..9, unread: true, ..Bad::new() });
        assert!(r.is_err() && now == done);
    }
}
