//! The Wi‑Fi network list (the Wi‑Fi panel and the Control Center's Wi‑Fi view).

use super::scroll::List;
use super::*;

/// Height of a network's row (DIP).
const NET_H: f32 = 34.0;

impl Panel {
    pub(super) fn build_wifi(&mut self) -> (f32, f32) {
        let s = self.s;
        let w = 300.0;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let mut y = 10.0 * s;
        self.text(rf(p, y, wr, y + 30.0 * s), "Wi‑Fi", Font::Title, false, Align::Left);
        if self.wifi.present {
            let sh = 22.0 * s;
            let cy = y + 15.0 * s;
            let pending = self.wifi_pending.is_some();
            self.els.push(El::Switch { r: rf(wr - 38.0 * s, cy - sh / 2.0, wr, cy + sh / 2.0), on: self.wifi.radio_on, id: A_WIFI, pending });
        }
        y += 34.0 * s;
        y = self.refused_note(y, w, true);
        // On a cable: the wired link first (Windows shows it in the same place).
        if let Some((name, speed)) = self.wired.clone() {
            self.text(rf(p, y, wr, y + 16.0 * s), "Ethernet", Font::SmallBold, true, Align::Left);
            y += 19.0 * s;
            let (h, d) = (34.0 * s, 26.0 * s);
            self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch: G_ETHERNET, on: true, flat: false, wifi: None, id: 0, pending: false });
            let tx = p + d + 10.0 * s;
            self.text(rf(tx, y + 2.0 * s, wr, y + h / 2.0 + 3.0 * s), name, Font::BodyBold, false, Align::Left);
            let sub = if speed.is_empty() { "Connected".to_string() } else { format!("Connected · {speed}") };
            self.text(rf(tx, y + h / 2.0 + 1.0 * s, wr, y + h - 2.0 * s), sub, Font::Tiny, true, Align::Left);
            y += h + 4.0 * s;
            self.els.push(El::Sep(p, wr, y));
            y += 8.0 * s;
        }
        // A password / Join Other Network sheet takes the list's place (macOS).
        if self.wfx.sheet.is_some() {
            return (w, self.sheet_layout(y, w));
        }
        y = self.wifi_list(y, w);
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y += 6.0 * s;
        y = self.row(y, w, G_GEAR, "Wi‑Fi Settings…", A_WIFI_SETTINGS);
        (w, y + 8.0 * s)
    }

    /// The Wi‑Fi status was asked for and isn't here yet.
    pub(super) fn wifi_waiting(&self) -> bool {
        !self.wifi_loaded && !self.wifi.present && !self.wifi.failed
    }

    /// The network list (Wi‑Fi panel and the Control Center's Wi‑Fi view).
    pub(super) fn wifi_list(&mut self, mut y: f32, w: f32) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        if !self.wifi.present {
            if self.wifi_waiting() {
                // (An unlabeled spinner, HIG 26; `spin_tick` ends it after 10 s.)
                self.els.push(El::Wifi(wifi::WEl::Spinner { r: rf(p, y, p + 18.0 * s, y + 18.0 * s) }));
                return y + 22.0 * s;
            }
            let msg = if self.wifi.failed { "Couldn’t read the Wi‑Fi status" } else { "No Wi‑Fi adapter" };
            self.text(rf(p, y, wr, y + 18.0 * s), msg, Font::Small, true, Align::Left);
            y += 22.0 * s;
            if self.wifi.failed {
                y = self.row(y, w, G_RETRY, "Try Again", A_RETRY);
            }
        } else if self.wifi.radio_on {
            let nets = self.wifi.nets.clone();
            if let Some(c) = nets.iter().find(|n| n.connected) {
                self.text(rf(p, y, wr, y + 16.0 * s), "Connected Network", Font::SmallBold, true, Align::Left);
                y += 19.0 * s;
                y = self.net_row(y, w, c, true, 0);
                // Opened with Alt (Option-click): the connection details.
                y = self.wifi_details(y, w);
            }
            let others: Vec<&WifiNet> = nets.iter().filter(|n| !n.connected).take(NET_ROWS).collect();
            let searching = self.wifi.scanning && !self.wifi.denied;
            if !others.is_empty() || (nets.is_empty() && searching) {
                y += 4.0 * s;
                self.text(rf(p, y, wr - 24.0 * s, y + 16.0 * s), "Other Networks", Font::SmallBold, true, Align::Left);
                // (While searching: a spinner, no text, HIG 26.)
                if searching {
                    self.els.push(El::Wifi(wifi::WEl::Spinner { r: rf(wr - 16.0 * s, y, wr, y + 16.0 * s) }));
                }
                y += 19.0 * s;
                let (slot, top, n) = (self.list_begin(List::Nets), y, others.len());
                for n in others {
                    let id = A_NET + self.net_rows.len() as u32;
                    self.net_rows.push(n.ssid.clone());
                    y = self.net_row(y, w, n, false, id);
                }
                y = self.list_end(slot, w, top, y, n, NET_H * s);
            } else if nets.is_empty() && self.wifi.denied {
                self.text(rf(p, y, wr, y + 18.0 * s), "Turn on Location to see networks.", Font::Small, true, Align::Left);
                y += 20.0 * s;
                y = self.row(y, w, G_GEAR, "Location Settings…", A_WIFI_LOCATION);
            } else if nets.is_empty() && self.wifi.failed && !self.wifi.scanning {
                self.text(rf(p, y, wr, y + 18.0 * s), "Couldn’t list the networks", Font::Small, true, Align::Left);
                y += 20.0 * s;
                y = self.row(y, w, G_RETRY, "Try Again", A_RETRY);
            } else if nets.is_empty() {
                self.text(rf(p, y, wr, y + 18.0 * s), "No networks found", Font::Small, true, Align::Left);
                y += 22.0 * s;
            }
            // Join Other Network (hidden networks), in aroot's own sheet.
            y = self.wifi_other_row(y, w, A_WIN_NETS);
        } else {
            self.text(rf(p, y, wr, y + 18.0 * s), "Wi‑Fi is off", Font::Small, true, Align::Left);
            y += 22.0 * s;
        }
        y
    }

    /// `on` = the connected network (gets a Disconnect button; the row itself does nothing,
    /// like macOS). Other rows connect on click (`id`).
    pub(super) fn net_row(&mut self, y: f32, w: f32, n: &WifiNet, on: bool, id: u32) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, w * s - 14.0 * s);
        let h = NET_H * s;
        let bw = 78.0 * s;
        if on {
            // Right-click on a saved network: Auto-Join / Forget This Network (the other rows are
            // found by their id).
            self.wfx.rows.push((rf(6.0 * s, y, w * s - 6.0 * s, y + h), n.profile.clone()));
            self.els.push(El::Row { r: rf(wr - bw, y + 5.0 * s, wr + 6.0 * s, y + h - 5.0 * s), id: A_DISCONNECT });
            self.text(rf(wr - bw, y, wr + 6.0 * s, y + h), "Disconnect", Font::Small, true, Align::Center);
        } else {
            self.els.push(El::Row { r: rf(6.0 * s, y, w * s - 6.0 * s, y + h), id });
        }
        let d = 26.0 * s;
        let bars = if n.signal >= 67 { 3 } else if n.signal >= 34 { 2 } else { 1 };
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch: G_WIFI, on, flat: false, wifi: Some(bars), id: 0, pending: false });
        let f = if on { Font::BodyBold } else { Font::Body };
        let status = match (&self.connecting, &self.connect_failed) {
            (Some((c, _)), _) if *c == n.ssid => Some("Connecting…"),
            (_, Some(c)) if *c == n.ssid => Some("Couldn’t connect"),
            _ => None,
        };
        let tx = p + d + 10.0 * s;
        let right = if on { wr - bw - 6.0 * s } else { wr - 22.0 * s };
        match status {
            Some(st) => {
                self.text(rf(tx, y + 2.0 * s, right, y + h / 2.0 + 3.0 * s), n.ssid.clone(), f, false, Align::Left);
                self.text(rf(tx, y + h / 2.0 + 1.0 * s, right, y + h - 2.0 * s), st, Font::Tiny, true, Align::Left);
            }
            None => self.text(rf(tx, y, right, y + h), n.ssid.clone(), f, false, Align::Left),
        }
        if status == Some("Connecting…") {
            self.els.push(El::Wifi(wifi::WEl::Spinner { r: rf(wr - 16.0 * s, y, wr, y + h) }));
        } else if n.secure && !on {
            self.glyph(rf(wr - 16.0 * s, y, wr, y + h), G_LOCK, 12.0 * s, true);
        }
        y + h
    }
}
