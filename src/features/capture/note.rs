//! A new item in a Markdown note, put in without rewriting the note.
//!
//! The note is opened so that nobody else can write, move or delete it meanwhile, read, and only
//! the new lines are written: at the end, or before an empty `- [ ]` kept there as a place to
//! write. What follows them (that placeholder, blank lines) is written again after them; nothing
//! before them is touched. So its encoding, byte order mark, line ends, links, attributes and
//! permissions stay, and no second file appears that a synced folder would pick up. If anything
//! goes wrong the note is put back as it was.

use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

/// A note that is not there yet starts with this.
const NEW: &str = "# Inbox\n\n";

/// How the note's text is stored, with the length of its byte order mark.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Encoding {
    Utf8(usize),
    Utf16Le(usize),
    Utf16Be,
    /// Not UTF-8: the system's old code page. Read as one character per byte, which is all the
    /// places in it need (a line end is never part of another character there).
    Ansi,
}

fn decode(b: &[u8]) -> Option<(String, Encoding)> {
    let wide = |b: &[u8], f: fn([u8; 2]) -> u16| {
        let (pairs, rest) = b.as_chunks::<2>();
        // (A broken pair becomes one replacement character: the count stays the same.)
        rest.is_empty().then(|| String::from_utf16_lossy(&pairs.iter().map(|p| f(*p)).collect::<Vec<u16>>()))
    };
    match b {
        [0xFF, 0xFE, rest @ ..] => Some((wide(rest, u16::from_le_bytes)?, Encoding::Utf16Le(2))),
        [0xFE, 0xFF, rest @ ..] => Some((wide(rest, u16::from_be_bytes)?, Encoding::Utf16Be)),
        [0xEF, 0xBB, 0xBF, rest @ ..] => Some((std::str::from_utf8(rest).ok()?.to_string(), Encoding::Utf8(3))),
        // Without a mark: nearly every second byte is zero.
        _ if b.len() >= 4 && b.iter().skip(1).step_by(2).filter(|&&x| x == 0).count() * 4 > b.len() / 2 * 3 => Some((wide(b, u16::from_le_bytes)?, Encoding::Utf16Le(0))),
        _ => Some(match std::str::from_utf8(b) {
            Ok(t) => (t.to_string(), Encoding::Utf8(0)),
            Err(_) => (b.iter().map(|&c| char::from(c)).collect(), Encoding::Ansi),
        }),
    }
}

/// Where the text's byte `at` is in the file.
fn place(text: &str, at: usize, enc: Encoding) -> usize {
    match enc {
        Encoding::Utf8(bom) => bom + at,
        Encoding::Utf16Le(bom) => bom + 2 * text[..at].encode_utf16().count(),
        Encoding::Utf16Be => 2 + 2 * text[..at].encode_utf16().count(),
        Encoding::Ansi => text[..at].chars().count(),
    }
}

/// `t` in the note's encoding; None = it has characters that encoding doesn't.
fn encode(t: &str, enc: Encoding) -> Option<Vec<u8>> {
    match enc {
        Encoding::Utf8(_) => Some(t.as_bytes().to_vec()),
        Encoding::Utf16Le(_) => Some(t.encode_utf16().flat_map(u16::to_le_bytes).collect()),
        Encoding::Utf16Be => Some(t.encode_utf16().flat_map(u16::to_be_bytes).collect()),
        Encoding::Ansi if t.is_ascii() => Some(t.as_bytes().to_vec()),
        Encoding::Ansi => {
            use windows::core::BOOL;
            use windows::Win32::Globalization::{GetACP, WideCharToMultiByte, CP_ACP, CP_UTF8, WC_NO_BEST_FIT_CHARS};
            if unsafe { GetACP() } == CP_UTF8 {
                return Some(t.as_bytes().to_vec());
            }
            let w: Vec<u16> = t.encode_utf16().collect();
            let mut out = vec![0u8; w.len() * 4];
            let mut lost = BOOL(0);
            let n = unsafe { WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, &w, Some(&mut out), None, Some(&mut lost)) };
            if n <= 0 || lost.as_bool() {
                return None;
            }
            out.truncate(n as usize);
            Some(out)
        }
    }
}

/// The lines of the item for `body`: the first one is the task, the others go on under it,
/// indented so they stay part of it. Empty without any text.
pub fn item(body: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    for l in body.split(['\n', '\r']).map(str::trim_end).filter(|l| !l.trim().is_empty()) {
        v.push(if v.is_empty() { format!("- [ ] {}", l.trim_start()) } else { format!("  {l}") });
    }
    v
}

/// The line belongs to a list: a new item goes right under it.
fn in_list(l: &str) -> bool {
    let digits = l.bytes().take_while(|b| b.is_ascii_digit()).count();
    let rest = &l.as_bytes()[digits..];
    match rest {
        [b' ' | b'\t', ..] if digits == 0 => true,
        [b'-' | b'*' | b'+', b' ' | b'\t', ..] => digits == 0,
        [b'.' | b')', b' ' | b'\t', ..] => digits > 0,
        _ => false,
    }
}

/// Where the item goes into `t` (a byte of it) and what is written there.
fn plan(t: &str, item: &[String]) -> (usize, String) {
    let lines: Vec<&str> = t.split_inclusive('\n').collect();
    let eol = match lines.iter().rev().find(|l| l.ends_with('\n')) {
        Some(l) if l.ends_with("\r\n") => "\r\n",
        _ => "\n",
    };
    let new = item.join(eol) + eol;
    let end = |at: usize| if at > 0 && !t[..at].ends_with('\n') { (at, format!("{eol}{new}")) } else { (at, new.clone()) };
    let Some(i) = lines.iter().rposition(|l| !l.trim().is_empty()) else { return end(t.len()) };
    let start: usize = lines[..i].iter().map(|l| l.len()).sum();
    let last = lines[i].trim_end();
    if last.trim_start() == "- [ ]" {
        // An empty box kept as the last line (an Obsidian habit) stays the last one.
        (start, new)
    } else if in_list(last) {
        end(start + lines[i].len())
    } else {
        // After a heading or a paragraph, below the blank lines that follow it.
        end(t.len())
    }
}

/// What `insert_in` needs of an open note.
trait Note: Read + Write + Seek {
    fn cut(&mut self, len: u64) -> std::io::Result<()>;
}

impl Note for std::fs::File {
    fn cut(&mut self, len: u64) -> std::io::Result<()> {
        self.set_len(len)
    }
}

/// Windows' own words for an error, without the number behind them.
fn say(e: &std::io::Error) -> String {
    let t = e.to_string();
    t.split(" (os error").next().unwrap_or(&t).to_string()
}

fn insert_in(f: &mut impl Note, item: &[String]) -> Result<(), String> {
    fn all(f: &mut impl Note) -> std::io::Result<Vec<u8>> {
        let mut b = Vec::new();
        f.seek(SeekFrom::Start(0))?;
        f.read_to_end(&mut b)?;
        Ok(b)
    }
    fn put(f: &mut impl Note, at: usize, b: &[u8]) -> std::io::Result<()> {
        f.seek(SeekFrom::Start(at as u64))?;
        f.write_all(b)?;
        f.flush()
    }
    let old = all(f).map_err(|e| say(&e))?;
    let (text, enc) = decode(&old).ok_or("The note is not a text file.")?;
    let (at, new) = plan(&text, item);
    let at = place(&text, at, enc);
    let mut tail = encode(&new, enc).ok_or("The note\u{2019}s old text encoding can\u{2019}t hold these characters.")?;
    tail.extend_from_slice(&old[at..]);
    let why = match put(f, at, &tail).and_then(|_| all(f)) {
        Ok(now) if now.get(..at) == Some(&old[..at]) && now[at..] == tail => return Ok(()),
        Ok(_) => "The note does not read back as written.".to_string(),
        Err(e) => say(&e),
    };
    put(f, at, &old[at..]).and_then(|_| f.cut(old.len() as u64)).map_err(|e| format!("{why} (not put back: {})", say(&e)))?;
    Err(why)
}

/// Put `item` into the note at `p` (made if it isn't there). The error is a sentence for people.
pub fn insert(p: &Path, item: &[String]) -> Result<(), String> {
    let mut tries = 0;
    loop {
        // Others may read it meanwhile, not write, move or delete it.
        let e = match std::fs::OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ.0).open(p) {
            Ok(mut f) => return insert_in(&mut f, item),
            Err(e) => e,
        };
        let busy = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION].iter().any(|c| e.raw_os_error() == Some(c.0 as i32));
        match e.kind() {
            // Somebody is writing it right now (an editor saving, a sync program): again, shortly.
            _ if busy && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(80));
            }
            _ if busy => return Err("The note is in use by another program.".into()),
            std::io::ErrorKind::NotFound if tries < 10 => {
                tries += 1;
                match create(p, item) {
                    // It appeared meanwhile.
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Err("Windows doesn\u{2019}t allow a new note there.".into()),
                    Err(_) => return Err("The note\u{2019}s folder can\u{2019}t be reached.".into()),
                    Ok(()) => return Ok(()),
                }
            }
            std::io::ErrorKind::PermissionDenied => return Err("Windows doesn\u{2019}t allow changing the note.".into()),
            _ => return Err("The note can\u{2019}t be opened.".into()),
        }
    }
}

fn create(p: &Path, item: &[String]) -> std::io::Result<()> {
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(p)?;
    let r = f.write_all((NEW.to_string() + &item.join("\n") + "\n").as_bytes());
    drop(f);
    if r.is_err() {
        // Never a half-written one that the next try would add to.
        let _ = std::fs::remove_file(p);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A note in memory that stops taking bytes after `room` more.
    struct Mem {
        c: Cursor<Vec<u8>>,
        room: usize,
    }
    impl Read for Mem {
        fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
            self.c.read(b)
        }
    }
    impl Seek for Mem {
        fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
            self.c.seek(p)
        }
    }
    impl Write for Mem {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            // Bytes that are there already can always be written over (a full disk).
            let have = self.c.get_ref().len() - self.c.position() as usize;
            let n = b.len().min(have + self.room);
            self.room -= n.saturating_sub(have);
            self.c.write(&b[..n])
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Note for Mem {
        fn cut(&mut self, len: u64) -> std::io::Result<()> {
            self.c.get_mut().truncate(len as usize);
            Ok(())
        }
    }

    fn after(old: &[u8], body: &str) -> Vec<u8> {
        let mut m = Mem { c: Cursor::new(old.to_vec()), room: usize::MAX / 2 };
        insert_in(&mut m, &item(body)).unwrap();
        m.c.into_inner()
    }

    fn text(old: &str, body: &str) -> String {
        String::from_utf8(after(old.as_bytes(), body)).unwrap()
    }

    #[test]
    fn an_item_goes_under_the_list() {
        assert_eq!(text("", "x"), "- [ ] x\n");
        assert_eq!(text("# Ideas\n\n- [ ] one\n", "two"), "# Ideas\n\n- [ ] one\n- [ ] two\n");
        assert_eq!(text("- [ ] one", "two"), "- [ ] one\n- [ ] two\n", "no line end at the end");
        assert_eq!(text("- [ ] one\n- [ ] \n", "two"), "- [ ] one\n- [ ] two\n- [ ] \n", "the empty box stays last");
        assert_eq!(text("- [ ] one\n- [ ]", "two"), "- [ ] one\n- [ ] two\n- [ ]");
        assert_eq!(text("- one\n  more\n\n\n", "two"), "- one\n  more\n- [ ] two\n\n\n", "blank lines stay");
        assert_eq!(text("# Inbox\n\n", "x"), "# Inbox\n\n- [ ] x\n", "a heading keeps its blank line");
        assert_eq!(text("Words\n", "x"), "Words\n- [ ] x\n");
        assert_eq!(text("1. a\n\n", "x"), "1. a\n- [ ] x\n\n");
    }

    #[test]
    fn more_lines_stay_part_of_the_item() {
        assert_eq!(item("  call Ana \r\n\r\nabout the trip\r\n  - tickets\n"), ["- [ ] call Ana", "  about the trip", "    - tickets"]);
        assert_eq!(item(" \r\n "), Vec::<String>::new());
        assert_eq!(text("- [ ] a\r\n", "b\nc"), "- [ ] a\r\n- [ ] b\r\n  c\r\n", "the note's line ends");
    }

    #[test]
    fn the_encoding_and_mixed_line_ends_stay() {
        assert_eq!(after(b"\xEF\xBB\xBF- a\r\n- b\n- c\r\n", "\u{e9}"), "\u{feff}- a\r\n- b\n- c\r\n- [ ] \u{e9}\r\n".as_bytes());
        let le = |t: &str| t.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let be = |t: &str| t.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
        assert_eq!(after(&le("\u{feff}- \u{1F600}\n- [ ] \n"), "\u{2713} x"), le("\u{feff}- \u{1F600}\n- [ ] \u{2713} x\n- [ ] \n"));
        assert_eq!(after(&be("\u{feff}- a\n"), "b"), be("\u{feff}- a\n- [ ] b\n"));
        assert_eq!(after(&le("- abc\n"), "b"), le("- abc\n- [ ] b\n"), "without a mark");
        // One byte per character, not UTF-8.
        assert_eq!(after(b"- caf\xE9\n", "b"), b"- caf\xE9\n- [ ] b\n");
        assert!(encode("\u{4e2d}\u{1F600}", Encoding::Ansi).is_none_or(|b| b == "\u{4e2d}\u{1F600}".as_bytes()), "never a question mark instead");
    }

    #[test]
    fn a_full_disk_leaves_the_note_as_it_was() {
        for room in 0..12 {
            let old = b"- [ ] one\n- [ ] \n\n";
            let mut m = Mem { c: Cursor::new(old.to_vec()), room };
            assert!(insert_in(&mut m, &item("something longer")).is_err());
            assert_eq!(m.c.get_ref().as_slice(), old, "room for {room}");
        }
    }

    #[test]
    fn files_are_made_and_a_busy_one_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("aroot-note-{}", std::process::id()));
        let p = dir.join("deep").join("Inbox.md");
        insert(&p, &item("first")).unwrap();
        insert(&p, &item("second")).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# Inbox\n\n- [ ] first\n- [ ] second\n");
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1, "no second file beside it");
        {
            let _writer = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            assert_eq!(insert(&p, &item("third")).unwrap_err(), "The note is in use by another program.");
        }
        let ro = dir.join("ro.md");
        std::fs::write(&ro, "- a\n").unwrap();
        let mut perm = std::fs::metadata(&ro).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&ro, perm.clone()).unwrap();
        assert!(insert(&ro, &item("b")).is_err());
        assert_eq!(std::fs::read_to_string(&ro).unwrap(), "- a\n");
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        let _ = std::fs::set_permissions(&ro, perm);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
