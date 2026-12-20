//! The Battery panel.

use super::*;

impl Panel {
    pub(super) fn build_battery(&mut self) -> (f32, f32) {
        let s = self.s;
        // ≈ 319 pt wide on macOS 27 (measured).
        let w = 318.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let mut y = 10.0 * s;
        self.text(rf(p, y, wr, y + 26.0 * s), "Battery", Font::Title, false, Align::Left);
        match &self.batt {
            Some(b) => {
                let (pct, charging, ac, saver, left) = (b.percent, b.charging, b.ac, b.saver, b.secs_left);
                let power = if charging { bar::Power::Charging } else if ac { bar::Power::Plugged } else { bar::Power::Battery };
                self.els.push(El::Battery { r: rf(wr - 30.0 * s, y, wr, y + 26.0 * s), pct, power, saver });
                self.text(rf(p, y, wr - 36.0 * s, y + 26.0 * s), format!("{pct}%"), Font::BodyBold, true, Align::Right);
                y += 30.0 * s;
                let src = if ac { "Power Source: Power Adapter" } else { "Power Source: Battery" };
                self.text(rf(p, y, wr, y + 17.0 * s), src, Font::Small, true, Align::Left);
                y += 18.0 * s;
                let status = if ac && pct >= 100 {
                    "Fully Charged".to_string()
                } else if ac {
                    if charging { "Charging".to_string() } else { "Plugged in, not charging".to_string() }
                } else {
                    match left {
                        Some(sec) => format!("About {} h {} min remaining", sec / 3600, (sec % 3600) / 60),
                        None => "Estimating time remaining…".to_string(),
                    }
                };
                self.text(rf(p, y, wr, y + 17.0 * s), status, Font::Small, true, Align::Left);
                y += 18.0 * s;
                if saver {
                    self.text(rf(p, y, wr, y + 17.0 * s), "Battery saver is on", Font::Small, true, Align::Left);
                    y += 18.0 * s;
                }
            }
            None => {
                y += 30.0 * s;
                let msg = if self.batt_failed { "Couldn’t read the battery" } else { "No battery" };
                self.text(rf(p, y, wr, y + 17.0 * s), msg, Font::Small, true, Align::Left);
                y += 18.0 * s;
                if self.batt_failed {
                    y = self.row(y + 4.0 * s, w, G_RETRY, "Try Again", A_RETRY);
                }
            }
        }
        y += 8.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y += 10.0 * s;
        if let Some(sel) = self.mode {
            self.text(rf(p, y, wr, y + 16.0 * s), "Power Mode", Font::SmallBold, true, Align::Left);
            if sel.is_none() {
                self.text(rf(p, y, wr, y + 16.0 * s), "Custom", Font::Tiny, true, Align::Right);
            }
            y += 21.0 * s;
            self.els.push(El::Seg { r: rf(p, y, wr, y + 28.0 * s), labels: ["Low Power", "Automatic", "High Power"], sel, id: A_MODE });
            y += 38.0 * s;
            self.els.push(El::Sep(p, wr, y));
            y += 6.0 * s;
        }
        // No "Show Percentage" here: it is Settings > Menu Bar's switch (one place for it).
        y = self.row(y, w, G_GEAR, "Battery Settings…", A_BATT_SETTINGS);
        (w, y + 8.0 * s)
    }
}
