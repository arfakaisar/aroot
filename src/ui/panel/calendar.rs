//! The Calendar panel (the clock's month view with vault dates).

use super::*;

impl Panel {
    /// New dates for the calendar; the panel shows the current month again.
    pub fn set_calendar_events(&mut self, events: Vec<crate::features::CalEvent>) {
        self.cal_events = events;
        self.cal_offset = 0;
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
        self.text(rf(p, yy, wr - 70.0 * s, yy + hh), format!("{} {y}", MONTH_NAMES[(m - 1) as usize]), Font::Title, false, Align::Left);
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

        // ---- weekday header, Monday first
        let cw = (wr - p) / 7.0;
        for (k, wd) in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].iter().enumerate() {
            let x = p + cw * k as f32;
            self.text(rf(x, yy, x + cw, yy + 16.0 * s), *wd, Font::Tiny, true, Align::Center);
        }
        yy += 20.0 * s;

        // ---- month grid (as many weeks as the month needs)
        let first = days_from_civil(y, m, 1);
        let lead = (first + 3).rem_euclid(7); // 1970-01-01 was a Thursday; 0 = Monday
        let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
        let len = days_from_civil(ny, nm, 1) - first;
        let weeks = ((lead + len) as f32 / 7.0).ceil() as i64;
        let ch = 30.0 * s;
        let marked: Vec<i64> = self.cal_events.iter().filter(|e| !e.approx).map(|e| e.day).collect();
        for k in 0..weeks * 7 {
            let day = first - lead + k;
            let (_, dm, dd) = civil_from_days(day);
            let (row, colm) = ((k / 7) as f32, (k % 7) as f32);
            let r = rf(p + cw * colm, yy + ch * row, p + cw * (colm + 1.0), yy + ch * (row + 1.0));
            self.els.push(El::Day { r, n: dd, today: day == today, mark: marked.contains(&day), dim: dm != m });
        }
        yy += ch * weeks as f32 + 8.0 * s;

        // ---- upcoming dates (vault)
        self.els.push(El::Sep(p, wr, yy));
        yy += 8.0 * s;
        self.text(rf(p, yy, wr, yy + 16.0 * s), "Upcoming", Font::SmallBold, true, Align::Left);
        yy += 20.0 * s;
        let events: Vec<crate::features::CalEvent> = self.cal_events.iter().take(5).cloned().collect();
        if events.is_empty() {
            self.text(rf(p, yy, wr, yy + 18.0 * s), "No upcoming dates", Font::Small, true, Align::Left);
            yy += 24.0 * s;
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
        const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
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
            let wd = DAYS[(e.day + 3).rem_euclid(7) as usize];
            match e.days {
                0 => "Today".to_string(),
                1 => "Tomorrow".to_string(),
                n if n < 7 => format!("{wd}, {}", e.label),
                n => format!("{} {} · in {n} days", &wd[..3], e.label),
            }
        };
        let tx = l + 11.0 * s;
        self.text(rf(tx, y + 3.0 * s, r, y + 21.0 * s), e.what.clone(), Font::BodyBold, false, Align::Left);
        self.text(rf(tx, y + 20.0 * s, r, y + 35.0 * s), when, Font::Tiny, true, Align::Left);
        y + rh
    }
}
