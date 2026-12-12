//! Today: upcoming dates from a Markdown table (e.g. "Tanggal penting" in Vault Utama's
//! `Fokus Sekarang.md`). Every table row whose first cell is a date counts:
//! `| 6 Des 2026 | Pengumuman 10 finalis IITC | vault IITC |`, `| Januari 2027 | … |`.
//! Indonesian and English month names. The file is re-read only when its mtime changes.

use std::time::SystemTime;

use super::settings::Settings;
use super::CalEvent;

#[derive(Default)]
pub struct Today {
    file: String,
    mtime: Option<SystemTime>,
    rows: Vec<(i64, String, String, bool)>, // (day number, label, what, approx)
    items: Vec<CalEvent>,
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

fn parse_file(text: &str) -> Vec<(i64, String, String, bool)> {
    let mut v = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(|c| c.trim()).collect();
        if cells.len() < 2 {
            continue;
        }
        if let Some((n, label, approx)) = parse_date(cells[0]) {
            let what = cells[1].replace("[[", "").replace("]]", "").replace("**", "");
            v.push((n, label, what, approx));
        }
    }
    v
}

impl Today {
    /// Re-read when the file or the day changed. true = items changed.
    pub fn refresh(&mut self, s: &Settings) -> bool {
        if s.today_file.is_empty() {
            let had = !self.items.is_empty();
            self.items.clear();
            return had;
        }
        let mtime = std::fs::metadata(&s.today_file).and_then(|m| m.modified()).ok();
        if s.today_file != self.file || mtime != self.mtime {
            match std::fs::read_to_string(&s.today_file) {
                // In use right now (an editor or a sync tool is writing it): the dates stay, and
                // the next look reads it again.
                Err(e) if s.today_file == self.file && mtime.is_some() && e.kind() != std::io::ErrorKind::InvalidData => {}
                r => {
                    self.file = s.today_file.clone();
                    self.mtime = mtime;
                    self.rows = r.map(|t| parse_file(&t)).unwrap_or_default();
                }
            }
        }
        let day = today_number();
        let mut items: Vec<CalEvent> = self
            .rows
            .iter()
            // Month-only dates stay listed until the month is over.
            .filter(|(n, _, _, approx)| *n >= day || (*approx && day - *n < 28))
            .map(|(n, label, what, approx)| CalEvent { day: *n, label: label.clone(), what: what.clone(), days: n - day, approx: *approx })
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
        assert_eq!(rows[0].2, "Pengumuman 10 finalis IITC");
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
