//! Today: upcoming dates from a Markdown table (e.g. "Tanggal penting" in Vault Utama's
//! `Fokus Sekarang.md`). Every table row whose first cell is a date counts:
//! `| 6 Des 2026 | Pengumuman 10 finalis IITC | vault IITC |`, `| Januari 2027 | … |`.
//! Indonesian and English month names. The file is re-read only when its mtime changes.
//!
//! Every row also remembers where it came from (`Source`): the heading its table is under and
//! the first link in it (`[[Note#Heading]]`, `[text](https://…)`), so a click opens the most
//! specific place there is ([`open`]).

use std::cell::RefCell;
use std::time::SystemTime;

use super::settings::Settings;
use super::CalEvent;

#[derive(Default)]
pub struct Today {
    file: String,
    mtime: Option<SystemTime>,
    rows: Vec<Row>,
    items: Vec<CalEvent>,
}

/// One dated table row.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    day: i64,
    label: String,
    what: String,
    approx: bool,
    src: Source,
}

/// Where a date comes from.
#[derive(Clone, Debug, Default, PartialEq)]
struct Source {
    /// The heading above its table.
    heading: Option<String>,
    /// The first link in the row.
    link: Option<Link>,
}

#[derive(Clone, Debug, PartialEq)]
enum Link {
    /// `[[target]]`: a note of the same vault, `Note` or `Note#Heading`.
    Note(String),
    Url(String),
}

/// How the last look at the dates note went (the calendar's empty and error states).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// No note is set (`today_file` in workflow.ini).
    #[default]
    Unset,
    Ok,
    /// The file is not there.
    Missing,
    /// It is there but can't be read (in use, no permission, not text).
    Unreadable,
}

/// What the calendar asks about the dates it was given: only the app's thread reads and writes it.
#[derive(Default)]
struct Shown {
    status: Status,
    file: String,
    /// The note is inside an Obsidian vault (`[[links]]` lead somewhere).
    in_vault: bool,
    rows: Vec<Row>,
}

thread_local! {
    static SHOWN: RefCell<Shown> = RefCell::default();
    /// The date a click wants opened (`pick`), until `CMD_TODAY_OPEN` takes it.
    static PICKED: RefCell<Option<CalEvent>> = const { RefCell::new(None) };
}

/// A date was clicked: the next `CMD_TODAY_OPEN` opens its place instead of just the note.
pub fn pick(e: &CalEvent) {
    PICKED.with(|p| *p.borrow_mut() = Some(e.clone()));
}

/// Open the picked date's place. false = none was picked.
pub fn open_picked() -> bool {
    let e = PICKED.with(|p| p.borrow_mut().take());
    if let Some(e) = &e {
        open(e);
    }
    e.is_some()
}

/// "Try Again" in the calendar: look at the note again, from scratch.
pub fn retry() -> Vec<CalEvent> {
    let mut t = Today::default();
    t.refresh(&Settings::load());
    t.events()
}

/// How the last look at the dates note went.
pub fn status() -> Status {
    SHOWN.with(|s| s.borrow().status)
}

impl Shown {
    fn row(&self, e: &CalEvent) -> Option<&Row> {
        self.rows.iter().find(|r| r.day == e.day && r.what == e.what)
    }

    fn link(&self, e: &CalEvent) -> Option<&Link> {
        self.row(e)?.src.link.as_ref().filter(|l| self.in_vault || matches!(l, Link::Url(_)))
    }
}

/// The headings the dates are listed under, in the note's order (a widget can show one of them).
pub fn headings() -> Vec<String> {
    SHOWN.with(|s| {
        let mut v: Vec<String> = Vec::new();
        for h in s.borrow().rows.iter().filter_map(|r| r.src.heading.as_ref()) {
            if !v.contains(h) {
                v.push(h.clone());
            }
        }
        v
    })
}

/// The heading a date is listed under in the note.
pub fn heading_of(e: &CalEvent) -> Option<String> {
    SHOWN.with(|s| s.borrow().row(e).and_then(|r| r.src.heading.clone()))
}

/// This date links to a place of its own (else a click can only open the note it is listed in).
pub fn has_link(e: &CalEvent) -> bool {
    SHOWN.with(|s| s.borrow().link(e).is_some())
}

/// Open the most specific place for a date: its own link, else its table's heading in the dates
/// note, else the note.
fn open(e: &CalEvent) {
    let (file, link, heading, in_vault) = SHOWN.with(|s| {
        let s = s.borrow();
        (s.file.clone(), s.link(e).cloned(), s.row(e).and_then(|r| r.src.heading.clone()), s.in_vault)
    });
    let target = match link {
        Some(Link::Url(u)) => return crate::system::shell::open_async(&u, None),
        Some(Link::Note(n)) => Some(n),
        // `None` = the dates note itself at this heading.
        None => None,
    };
    if file.is_empty() {
        return;
    }
    if !in_vault || (target.is_none() && heading.is_none()) {
        return super::projects::open_note(&file);
    }
    // Finding the vault reads Obsidian's list of vaults: not on the UI thread.
    let spawned = std::thread::Builder::new().name("aroot-date".into()).spawn(move || {
        let list = std::env::var_os("APPDATA").and_then(|d| std::fs::read_to_string(std::path::Path::new(&d).join("obsidian").join("obsidian.json")).ok()).unwrap_or_default();
        match vault_uri(&list, &file, target.as_deref(), heading.as_deref()) {
            Some(u) => crate::system::shell::open_async(&u, None),
            None => super::projects::open_note(&file),
        }
    });
    if let Err(e) = spawned {
        crate::util::log(&format!("cannot start a thread to open a date ({e})"));
    }
}

/// `obsidian://open` for a note link (`target`) or for `file` at `heading`. `list` = Obsidian's
/// own list of vaults: the innermost one that holds `file`, by its id (two vaults may share a
/// name). None = not one of them (`open?path=` then finds it, or asks).
fn vault_uri(list: &str, file: &str, target: Option<&str>, heading: Option<&str>) -> Option<String> {
    use crate::system::quick::url_encode as percent;
    let norm = |p: &str| p.replace('/', "\\").trim_end_matches('\\').to_string();
    let file = norm(file);
    let v = crate::system::json::parse(list).ok()?;
    let (id, rel) = v
        .get("vaults")?
        .obj()?
        .iter()
        .filter_map(|(id, v)| {
            let root = format!("{}\\", norm(v.get("path")?.str()?));
            let head = file.get(..root.len())?;
            (head.to_lowercase() == root.to_lowercase()).then(|| (id, file[root.len()..].replace('\\', "/")))
        })
        .min_by_key(|(_, rel)| rel.len())?;
    let place = match target {
        Some(t) => t.to_string(),
        None => {
            let note = rel.strip_suffix(".md").unwrap_or(&rel);
            match heading {
                Some(h) => format!("{note}#{h}"),
                None => note.to_string(),
            }
        }
    };
    Some(format!("obsidian://open?vault={}&file={}", percent(id), percent(&place)))
}

const MONTHS: [(&str, u32); 26] = [
    ("jan", 1), ("feb", 2), ("mar", 3), ("apr", 4), ("mei", 5), ("may", 5), ("jun", 6), ("jul", 7), ("agu", 8),
    ("agt", 8), ("aug", 8), ("sep", 9), ("okt", 10), ("oct", 10), ("nov", 11), ("des", 12), ("dec", 12),
    ("januari", 1), ("februari", 2), ("maret", 3), ("juni", 6), ("juli", 7), ("agustus", 8), ("oktober", 10),
    ("desember", 12), ("sept", 9),
];
const SHORT: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month(word: &str) -> Option<u32> {
    let w = word.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
    if w.len() < 3 {
        return None;
    }
    MONTHS.iter().find(|(n, _)| w == *n || (w.starts_with(n) && n.len() >= 3)).map(|(_, m)| *m)
}

/// Days since 1970-01-01 (proleptic Gregorian).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// "6 Des 2026" / "12–13 Des 2026" / "Januari 2027" -> (day number, label, approx).
pub fn parse_date(cell: &str) -> Option<(i64, String, bool)> {
    let words: Vec<&str> = cell.split_whitespace().collect();
    let year = words.iter().rev().find_map(|w| w.trim_matches(|c: char| !c.is_ascii_digit()).parse::<i64>().ok().filter(|y| (2000..2200).contains(y)))?;
    let m = words.iter().find_map(|w| month(w))?;
    let day = words.first().and_then(|w| {
        let digits: String = w.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok().filter(|d| (1..=31).contains(d))
    });
    let label = SHORT[(m - 1) as usize];
    Some(match day {
        Some(d) => (days_from_civil(year, m, d), format!("{d} {label}"), false),
        None => (days_from_civil(year, m, 1), format!("{label} {year}"), true),
    })
}

/// Today as days since 1970-01-01 (local time).
pub fn today_number() -> i64 {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    days_from_civil(t.wYear as i64, t.wMonth as u32, t.wDay as u32)
}

/// A Markdown heading's text as an Obsidian link names it (the characters that have a meaning
/// in a link become spaces).
fn heading(line: &str) -> Option<String> {
    let t = line.trim_start_matches('#');
    let level = line.len() - t.len();
    if !(1..=6).contains(&level) || !t.starts_with(' ') {
        return None;
    }
    let t = t.trim().trim_end_matches('#').replace(['#', '|', '^', '[', ']'], " ");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    (!t.is_empty()).then_some(t)
}

/// The first link in a cell: `[[Note]]`, `[[Note#Heading|shown]]` or `[shown](https://…)`.
fn first_link(cell: &str) -> Option<Link> {
    let wiki = cell.find("[[").and_then(|a| {
        let t = &cell[a + 2..];
        let t = t[..t.find("]]")?].split('|').next()?.trim();
        (!t.is_empty()).then(|| (a, Link::Note(t.to_string())))
    });
    let url = cell.find("](").and_then(|a| {
        let t = cell[a + 2..].split([')', ' ']).next()?;
        // Nothing but web pages and notes is ever opened from a note's text.
        let ok = ["https://", "http://", "obsidian://"].iter().any(|p| t.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)));
        ok.then(|| (a, Link::Url(t.to_string())))
    });
    match (wiki, url) {
        (Some(w), Some(u)) => Some(if w.0 < u.0 { w.1 } else { u.1 }),
        (w, u) => w.or(u).map(|x| x.1),
    }
}

/// A cell as plain text: links show their text, no bold marks.
pub(super) fn plain(cell: &str) -> String {
    let mut out = String::new();
    let mut rest = cell;
    while let Some(a) = rest.find('[') {
        out.push_str(&rest[..a]);
        rest = &rest[a..];
        let wiki = rest.strip_prefix("[[").and_then(|t| t.split_once("]]"));
        let md = || rest[1..].split_once("](").and_then(|(t, r)| r.split_once(')').map(|(_, r)| (t, r))).filter(|(t, _)| !t.contains(['[', ']']));
        let (shown, after) = match wiki {
            Some((t, after)) => (t.rsplit('|').next().unwrap_or(t).trim(), after),
            None => md().unwrap_or(("[", &rest[1..])),
        };
        out.push_str(shown);
        rest = after;
    }
    out.push_str(rest);
    out.replace("**", "")
}

fn parse_file(text: &str) -> Vec<Row> {
    let mut v = Vec::new();
    let (mut under, mut code) = (None, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            code = !code;
        }
        if code {
            continue;
        }
        if let Some(h) = heading(line) {
            under = Some(h);
        }
        if !line.starts_with('|') {
            continue;
        }
        // (`\|` inside a cell is a bar of its text, as in `[[Note\|shown]]`.)
        let line = line.replace("\\|", "\u{1}");
        let cells: Vec<String> = line.trim_matches('|').split('|').map(|c| c.trim().replace('\u{1}', "|")).collect();
        if cells.len() < 2 {
            continue;
        }
        if let Some((day, label, approx)) = parse_date(&cells[0]) {
            let src = Source { heading: under.clone(), link: cells[1..].iter().find_map(|c| first_link(c)) };
            v.push(Row { day, label, what: plain(&cells[1]), approx, src });
        }
    }
    v
}

impl Today {
    /// Re-read when the file or the day changed. true = items changed.
    pub fn refresh(&mut self, s: &Settings) -> bool {
        if s.today_file.is_empty() {
            let had = !self.items.is_empty();
            *self = Today::default();
            SHOWN.with(|s| *s.borrow_mut() = Shown::default());
            return had;
        }
        let mtime = std::fs::metadata(&s.today_file).and_then(|m| m.modified()).ok();
        if s.today_file != self.file || mtime != self.mtime {
            let status = match std::fs::read_to_string(&s.today_file) {
                // In use right now (an editor or a sync tool is writing it): the dates stay, and
                // the next look reads it again.
                Err(e) if s.today_file == self.file && mtime.is_some() && !self.rows.is_empty() && e.kind() != std::io::ErrorKind::InvalidData => None,
                Ok(t) => {
                    self.mtime = mtime;
                    self.rows = parse_file(&t);
                    Some(Status::Ok)
                }
                Err(e) => {
                    // Not text: read again once it changed. Anything else: at the next look.
                    self.mtime = mtime.filter(|_| e.kind() == std::io::ErrorKind::InvalidData);
                    self.rows.clear();
                    Some(if e.kind() == std::io::ErrorKind::NotFound { Status::Missing } else { Status::Unreadable })
                }
            };
            if let Some(status) = status {
                self.file = s.today_file.clone();
                let in_vault = super::projects::in_vault(&self.file);
                SHOWN.with(|s| *s.borrow_mut() = Shown { status, file: self.file.clone(), in_vault, rows: self.rows.clone() });
            }
        }
        let day = today_number();
        let mut items: Vec<CalEvent> = self
            .rows
            .iter()
            // Month-only dates stay listed until the month is over.
            .filter(|r| r.day >= day || (r.approx && day - r.day < 28))
            .map(|r| CalEvent { day: r.day, label: r.label.clone(), what: r.what.clone(), days: r.day - day, approx: r.approx })
            .collect();
        items.sort_by_key(|i| i.day);
        let changed = items != self.items;
        self.items = items;
        changed
    }

    pub fn events(&self) -> Vec<CalEvent> {
        self.items.clone()
    }

    /// Dot next to the clock: Some(true) = a date ≤ 2 days away (orange), Some(false) = one
    /// within `today_days` (quiet dot in the text colour), None = nothing soon.
    pub fn clock_dot(&self, s: &Settings) -> Option<bool> {
        let it = self.items.iter().find(|i| !i.approx && i.days >= 0)?;
        if it.days <= 2 {
            Some(true)
        } else {
            (s.today_days > 0 && it.days <= s.today_days).then_some(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2026, 12, 6) - days_from_civil(2026, 11, 30), 6);
        let (n, l, a) = parse_date("6 Des 2026").unwrap();
        assert_eq!((n, l.as_str(), a), (days_from_civil(2026, 12, 6), "6 Dec", false));
        let (_, l, a) = parse_date("Januari 2027").unwrap();
        assert_eq!((l.as_str(), a), ("Jan 2027", true));
        assert_eq!(parse_date("12–13 Des 2026").unwrap().1, "12 Dec");
        assert!(parse_date("Tanggal").is_none());
        assert!(parse_date("[[Kisi]]").is_none());
    }

    #[test]
    fn table() {
        let t = "| Tanggal | Agenda | Sumber |\n|---|---|---|\n| 6 Des 2026 | Pengumuman 10 finalis IITC | vault IITC |\n| [[Kisi]] | x | y |";
        let rows = parse_file(t);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].what, "Pengumuman 10 finalis IITC");
        assert_eq!(rows[0].src, Source::default());
    }

    #[test]
    fn sources() {
        let t = "# Focus\n## Important dates [2026]\n| 6 Dec 2026 | Finals | vault |\n| 7 Dec 2026 | See [[Trip\\|the trip]] | x |\n| 8 Dec 2026 | **Talk** | [site](https://example.org/a) |\n```\n# not a heading\n```\n| 9 Dec 2026 | [x](file:///c:/a.exe) | [[Plan#Week 2]] |";
        let r = parse_file(t);
        assert_eq!(r.len(), 4);
        assert!(r.iter().all(|r| r.src.heading.as_deref() == Some("Important dates 2026")));
        assert_eq!(r[0].src.link, None);
        assert_eq!((r[1].what.as_str(), &r[1].src.link), ("See the trip", &Some(Link::Note("Trip".into()))));
        assert_eq!((r[2].what.as_str(), &r[2].src.link), ("Talk", &Some(Link::Url("https://example.org/a".into()))));
        // Only web pages and notes open: the file link is skipped, the next cell's note is used.
        assert_eq!((r[3].what.as_str(), &r[3].src.link), ("x", &Some(Link::Note("Plan#Week 2".into()))));
        assert_eq!(plain("a [b] c"), "a [b] c");
        assert_eq!(heading("#tag"), None);
    }

    #[test]
    fn vault_links() {
        let list = r#"{"vaults":{"aa":{"path":"C:\\Notes"},"bb":{"path":"C:\\Notes\\Inner\\"},"cc":{"path":"D:\\Other"}}}"#;
        let uri = |f: &str, t, h| vault_uri(list, f, t, h);
        assert_eq!(uri("c:/notes/Focus.md", None, Some("Dates 1")).unwrap(), "obsidian://open?vault=aa&file=Focus%23Dates%201");
        // The innermost vault that holds it.
        assert_eq!(uri("C:\\Notes\\Inner\\a\\Focus.md", None, Some("D")).unwrap(), "obsidian://open?vault=bb&file=a%2FFocus%23D");
        assert_eq!(uri("C:\\Notes\\Focus.md", Some("Plan#Week 2"), Some("D")).unwrap(), "obsidian://open?vault=aa&file=Plan%23Week%202");
        assert_eq!(uri("C:\\NotesElsewhere\\Focus.md", None, Some("D")), None);
        assert_eq!(vault_uri("", "C:\\Notes\\Focus.md", None, None), None);
    }

    #[test]
    fn states() {
        let dir = std::env::temp_dir().join(format!("aroot-today-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("Dates.md");
        let mut s = Settings::load();
        s.today_file.clear();
        let mut t = Today::default();
        t.refresh(&s);
        assert_eq!(status(), Status::Unset);
        s.today_file = file.to_string_lossy().into_owned();
        t.refresh(&s);
        assert_eq!(status(), Status::Missing);
        let _ = std::fs::write(&file, [0xFFu8, 0xFE, 0xFF]);
        t.refresh(&s);
        assert_eq!(status(), Status::Unreadable);
        let _ = std::fs::write(&file, "| 6 Dec 2150 | Far away | [a](https://example.org) |");
        // (Another size and time, or the same second: a fresh reader sees it either way.)
        let mut t = Today::default();
        assert!(t.refresh(&s));
        assert_eq!(status(), Status::Ok);
        let e = t.events();
        assert!(e.len() == 1 && has_link(&e[0]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Inverse of [`days_from_civil`]: (year, month, day).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
mod civil_tests {
    use super::*;

    #[test]
    fn round_trip() {
        for d in [-1000, 0, 1, 20_000, days_from_civil(2026, 11, 30), days_from_civil(2028, 2, 29)] {
            let (y, m, dd) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, dd), d);
        }
        assert_eq!(civil_from_days(days_from_civil(2026, 12, 6)), (2026, 12, 6));
        // 2026-11-30 is a Monday: (day + 3) mod 7 == 0 means Monday.
        assert_eq!((days_from_civil(2026, 11, 30) + 3).rem_euclid(7), 0);
    }
}
