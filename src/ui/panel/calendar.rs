//! The Calendar panel (the clock's month view with vault dates).

use super::*;

/// The first day of the week in the user's regional format (0 = Monday ... 6 = Sunday).
fn first_weekday() -> i64 {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
    let mut buf = [0u16; 4];
    // (A null name = the user's default locale.)
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut buf)) };
    match (n >= 2).then(|| buf[0]) {
        Some(c @ 0x30..=0x36) => (c - 0x30) as i64,
        _ => 0,
    }
}

/// How many months after `from`'s month `to`'s is.
fn months_between(from: i64, to: i64) -> i64 {
    let ym = |d| {
        let (y, m, _) = crate::features::today::civil_from_days(d);
        y * 12 + m as i64
    };
    ym(to) - ym(from)
}

impl Panel {
    /// New dates for the calendar; the panel shows the current month again.
    pub fn set_calendar_events(&mut self, events: Vec<crate::features::CalEvent>) {
        self.cal_events = events;
        self.cal_offset = 0;
        self.cal_sel = None;
        self.cal_status = crate::features::today::status();
    }

    /// An upcoming date was clicked. One with a place of its own opens it. The others all live
    /// in the same note, so the first click shows the day in the month above and the next one
    /// opens the note (the Notification Center has no month: it opens the note at once).
    pub(super) fn cal_event_click(&mut self, i: usize) -> Option<Ext> {
        use crate::features::today;
        let e = self.cal_events.get(i)?.clone();
        if self.kind != Some(PanelKind::Calendar) || self.cal_sel == Some(i) || today::has_link(&e) {
            today::pick(&e);
            return Some(Ext::Workflow(crate::features::CMD_TODAY_OPEN));
        }
        self.cal_sel = Some(i);
        self.cal_offset = months_between(today::today_number(), e.day);
        None
    }

    pub(super) fn build_calendar(&mut self) -> (f32, f32) {
        use crate::features::today::{civil_from_days, days_from_civil, today_number};
        let s = self.s;
        let w = 300.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let today = today_number();
        let (ty, tm, _) = civil_from_days(today);
        let mi = ty * 12 + tm as i64 - 1 + self.cal_offset;
        let (y, m) = (mi.div_euclid(12), (mi.rem_euclid(12) + 1) as u32);

        // ---- header: "December 2026"  [Today]  ‹ ›
        let mut yy = 10.0 * s;
        let hh = 28.0 * s;
        self.text(rf(p, yy, wr - 70.0 * s, yy + hh), format!("{} {y}", crate::system::locale::month(m)), Font::Title, false, Align::Left);
        let d = 26.0 * s;
        let cy = yy + (hh - d) / 2.0;
        self.els.push(El::Circle { r: rf(wr - d * 2.0 - 4.0 * s, cy, wr - d - 4.0 * s, cy + d), ch: G_LEFT, on: false, flat: true, wifi: None, id: A_CAL_PREV, pending: false });
        self.els.push(El::Circle { r: rf(wr - d, cy, wr, cy + d), ch: G_RIGHT, on: false, flat: true, wifi: None, id: A_CAL_NEXT, pending: false });
        if self.cal_offset != 0 {
            let tr = rf(wr - d * 2.0 - 56.0 * s, cy + 2.0 * s, wr - d * 2.0 - 8.0 * s, cy + d - 2.0 * s);
            self.els.push(El::Row { r: tr, id: A_CAL_TODAY });
            self.text(tr, "Today", Font::SmallBold, false, Align::Center);
        }
        yy += hh + 6.0 * s;

        // ---- weekday header, from the first day of the week in Windows' regional format (the
        // names in its display language, `system::locale`)
        let fdw = first_weekday();
        let cw = (wr - p) / 7.0;
        for k in 0..7 {
            let x = p + cw * k as f32;
            self.text(rf(x, yy, x + cw, yy + 16.0 * s), crate::system::locale::day_shortest(k + fdw as usize), Font::Tiny, true, Align::Center);
        }
        yy += 20.0 * s;

        // ---- month grid (as many weeks as the month needs)
        let first = days_from_civil(y, m, 1);
        // 1970-01-01 was a Thursday (3 with Monday = 0); days before the 1st in its week.
        let lead = (first + 3 - fdw).rem_euclid(7);
        let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        let len = days_from_civil(ny, nm, 1) - first;
        let weeks = ((lead + len) as f32 / 7.0).ceil() as i64;
        let ch = 30.0 * s;
        let marked: Vec<i64> = self.cal_events.iter().filter(|e| !e.approx).map(|e| e.day).collect();
        // The clicked date's day gets a ring (a month-only date has no day).
        let sel = self.cal_sel.and_then(|i| self.cal_events.get(i)).filter(|e| !e.approx).map(|e| e.day);
        for k in 0..weeks * 7 {
            let day = first - lead + k;
            let (_, dm, dd) = civil_from_days(day);
            let (row, colm) = ((k / 7) as f32, (k % 7) as f32);
            let r = rf(p + cw * colm, yy + ch * row, p + cw * (colm + 1.0), yy + ch * (row + 1.0));
            self.els.push(El::Day { r, n: dd, today: day == today, mark: marked.contains(&day), dim: dm != m, sel: sel == Some(day) });
        }
        yy += ch * weeks as f32 + 8.0 * s;

        // ---- upcoming dates (vault)
        self.els.push(El::Sep(p, wr, yy));
        yy += 8.0 * s;
        self.text(rf(p, yy, wr, yy + 16.0 * s), "Upcoming", Font::SmallBold, true, Align::Left);
        yy += 20.0 * s;
        let events: Vec<crate::features::CalEvent> = self.cal_events.iter().take(5).cloned().collect();
        use crate::features::today::Status;
        let problem = match self.cal_status {
            Status::Missing => Some("The note with your dates isn’t there"),
            Status::Unreadable => Some("Couldn’t read the note with your dates"),
            Status::Unset => Some("Choose a note with your dates to see them here"),
            Status::Ok => None,
        };
        if events.is_empty() {
            self.text(rf(p, yy, wr, yy + 18.0 * s), problem.unwrap_or("No upcoming dates"), Font::Small, true, Align::Left);
            yy += 24.0 * s;
            match self.cal_status {
                Status::Ok => {}
                Status::Unset => yy = self.row(yy, w, G_GEAR, "Workflow Settings…", A_CAL_NOTE),
                _ => yy = self.row(yy, w, G_RETRY, "Try Again", A_RETRY),
            }
        }
        for (i, e) in events.iter().enumerate() {
            yy = self.upcoming_row(rf(6.0 * s, yy, w * s - 6.0 * s, yy), p, wr, e, A_CAL_EVENT + i as u32);
        }
        yy += 4.0 * s;
        self.els.push(El::Sep(p, wr, yy));
        yy += 6.0 * s;
        yy = self.row(yy, w, G_BELL, "Notifications…", A_CAL_NOTIF);
        yy = self.row(yy, w, G_CLOCK, "Date & Time Settings…", A_CAL_SETTINGS);
        (w, yy + 8.0 * s)
    }

    /// One upcoming date, as macOS Calendar's "Up Next" list: a calendar-colour bar, the title,
    /// and when it is under it ("Today", "Tomorrow", "Saturday, 19 Dec", "Mon 21 Dec · in 8
    /// days"). `row` gives the hover row's left / right and the top; the content runs from `l`
    /// to `r`. Returns the next row's top.
    pub(super) fn upcoming_row(&mut self, row: D2D_RECT_F, l: f32, r: f32, e: &crate::features::CalEvent, id: u32) -> f32 {
        let s = self.s;
        let (y, rh) = (row.top, 38.0 * s);
        self.els.push(El::Row { r: rf(row.left, y, row.right, y + rh), id });
        self.els.push(El::Mark(rf(l, y + 6.0 * s, l + 3.0 * s, y + rh - 6.0 * s)));
        let when = if e.approx {
            // Month-only date: `day` is the 1st of that month.
            match e.days {
                d if d <= 0 => format!("{} · this month", e.label),
                d if d < 32 => format!("{} · next month", e.label),
                d => format!("{} · in {} months", e.label, (d + 15) / 30),
            }
        } else {
            // 1970-01-01 was a Thursday; 0 = Monday.
            let wd = (e.day + 3).rem_euclid(7) as usize;
            match e.days {
                0 => "Today".to_string(),
                1 => "Tomorrow".to_string(),
                n if n < 7 => format!("{}, {}", crate::system::locale::day(wd), e.label),
                n => format!("{} {} · in {n} days", crate::system::locale::day_abbr(wd), e.label),
            }
        };
        let tx = l + 11.0 * s;
        // Shown in the month: the next click goes on to the note.
        let chosen = self.kind == Some(PanelKind::Calendar) && self.cal_sel == Some((id - A_CAL_EVENT) as usize);
        if chosen {
            self.glyph(rf(r - 12.0 * s, y, r, y + rh), G_RIGHT, 10.0 * s, true);
        }
        let r = if chosen { r - 18.0 * s } else { r };
        self.text(rf(tx, y + 3.0 * s, r, y + 21.0 * s), e.what.clone(), Font::BodyBold, false, Align::Left);
        self.text(rf(tx, y + 20.0 * s, r, y + 35.0 * s), when, Font::Tiny, true, Align::Left);
        y + rh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::today::days_from_civil;

    #[test]
    fn month_distance() {
        let d = |y, m, day| days_from_civil(y, m, day);
        assert_eq!(months_between(d(2026, 12, 31), d(2026, 12, 1)), 0);
        assert_eq!(months_between(d(2026, 12, 31), d(2027, 1, 1)), 1);
        assert_eq!(months_between(d(2026, 12, 5), d(2028, 2, 29)), 14);
        assert_eq!(months_between(d(2027, 1, 10), d(2026, 12, 1)), -1);
    }
}
