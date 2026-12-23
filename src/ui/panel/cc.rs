//! Control Center: what its modules are made of (`modules` puts them on the grid), and the Hotspot,
//! Focus, Display and Screen Mirroring detail views (`sound`, `playing`: the other two).

use super::*;

pub(super) fn out_glyph(k: OutKind) -> char {
    match k {
        OutKind::Headphones => G_HEADPHONE,
        OutKind::Display => G_MONITOR,
        OutKind::Speakers | OutKind::Other => G_SPEAKERS,
    }
}

impl Panel {
    // ------------------------------------------------------------ Control Center

    pub(super) fn build_control(&mut self) -> (f32, f32) {
        match self.view {
            CcView::Main => self.cc_main(),
            CcView::Wifi => self.cc_wifi(),
            CcView::Bluetooth => self.cc_bluetooth(),
            CcView::Hotspot => self.cc_hotspot(),
            CcView::Focus => self.cc_focus(),
            CcView::Display => self.cc_display(),
            CcView::Sound => self.cc_sound(),
            CcView::Mirror => self.cc_mirror(),
            CcView::Playing => self.cc_playing(),
            CcView::Edit => self.cc_edit(),
        }
    }

    pub(super) fn wifi_sub(&self) -> String {
        if !self.wifi_loaded {
            String::new()
        } else if !self.wifi.present {
            "Unavailable".into()
        } else if !self.wifi.radio_on {
            "Off".into()
        } else if let Some((c, _)) = &self.connecting {
            format!("Connecting to {c}…")
        } else {
            self.wifi.connected().map(|n| n.ssid.clone()).unwrap_or_else(|| "Not Connected".into())
        }
    }

    pub(super) fn bt_sub(&self) -> String {
        match (self.bt, self.bt_loaded) {
            (Some(true), _) => match self.bt_devs.iter().filter(|d| d.connected).count() {
                0 => "On".into(),
                1 => self.bt_devs.iter().find(|d| d.connected).map(|d| d.name.clone()).unwrap_or_default(),
                n => format!("{n} Devices"),
            },
            (Some(false), _) => "Off".into(),
            (None, false) => String::new(),
            (None, true) => "Unavailable".into(),
        }
    }

    pub(super) fn hot_sub(&self) -> String {
        match &self.hotspot {
            None => String::new(),
            Some(h) if !h.supported => "Unavailable".into(),
            Some(h) if h.on && h.clients > 0 => format!("{} Connected", h.clients),
            Some(h) if h.on => "On".into(),
            Some(_) => "Off".into(),
        }
    }

    /// One module item: a round toggle (`toggle`), title and subtitle. The rest of the row
    /// opens the module's detail view (`more`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cc_item(&mut self, r: D2D_RECT_F, ch: char, title: &str, sub: String, on: bool, pending: bool, toggle: u32, more: u32) {
        let s = self.s;
        let d = 30.0 * s;
        let cy = (r.top + r.bottom) / 2.0;
        self.els.push(El::Row { r, id: more });
        let cx = r.left + 4.0 * s;
        self.els.push(El::Circle { r: rf(cx, cy - d / 2.0, cx + d, cy + d / 2.0), ch, on, flat: false, wifi: None, id: toggle, pending });
        let tx = cx + d + 8.0 * s;
        if sub.is_empty() {
            self.text(rf(tx, cy - 9.0 * s, r.right - 4.0 * s, cy + 9.0 * s), title, Font::SmallBold, false, Align::Left);
        } else {
            self.text(rf(tx, cy - 15.0 * s, r.right - 4.0 * s, cy + 1.0 * s), title, Font::SmallBold, false, Align::Left);
            self.text(rf(tx, cy - 1.0 * s, r.right - 4.0 * s, cy + 14.0 * s), sub, Font::Tiny, true, Align::Left);
        }
    }

    /// Display / Sound module: title (opens the detail, with a chevron) and a slider; Sound gets
    /// an output button at the slider's end (macOS: the AirPlay audio button).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cc_slider_card(&mut self, r: D2D_RECT_F, title: &str, more: u32, id: u32, v: Option<f32>, ch: char, dim: bool, note: Option<&str>, output: Option<char>) {
        let s = self.s;
        let (l, y, full) = (r.left, r.top, r.right);
        let narrow = full - l < CC_W * s / 2.0;
        self.els.push(El::Card(r));
        self.els.push(El::Row { r: rf(l + 4.0 * s, y + 4.0 * s, full - 4.0 * s, y + 26.0 * s), id: more });
        self.text(rf(l + 12.0 * s, y + 5.0 * s, full - 30.0 * s, y + 25.0 * s), title, Font::SmallBold, false, Align::Left);
        self.glyph(rf(full - 26.0 * s, y + 5.0 * s, full - 10.0 * s, y + 25.0 * s), G_RIGHT, 10.0 * s, true);
        if let Some(n) = note {
            if narrow {
                // No room next to the title: where the slider would be.
                self.text(rf(l + 12.0 * s, y + 31.0 * s, full - 8.0 * s, y + 55.0 * s), n, Font::Tiny, true, Align::Left);
                return;
            }
            self.text(rf(l + 12.0 * s, y + 5.0 * s, full - 28.0 * s, y + 25.0 * s), n, Font::Tiny, true, Align::Right);
        }
        let sr = if output.is_some() { full - 42.0 * s } else { full - 10.0 * s };
        self.els.push(El::Slider { r: rf(l + 10.0 * s, y + 31.0 * s, sr, y + 55.0 * s), v, ch, id, dim });
        if let Some(g) = output {
            let d = 26.0 * s;
            let cx = full - 8.0 * s - d;
            self.els.push(El::Circle { r: rf(cx, y + 43.0 * s - d / 2.0, cx + d, y + 43.0 * s + d / 2.0), ch: g, on: false, flat: true, wifi: None, id: A_OUTPUT, pending: false });
        }
    }

    /// Detail header: back button, title and (optionally) the module's switch.
    pub(super) fn cc_header(&mut self, title: &str, switch: Option<(bool, bool, u32)>) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let y = 10.0 * s;
        let hh = 30.0 * s;
        let cy = y + hh / 2.0;
        let d = 26.0 * s;
        let bx = p - 6.0 * s;
        self.els.push(El::Circle { r: rf(bx, cy - d / 2.0, bx + d, cy + d / 2.0), ch: G_LEFT, on: false, flat: true, wifi: None, id: A_BACK, pending: false });
        self.text(rf(bx + d + 2.0 * s, y, wr - 46.0 * s, y + hh), title, Font::Title, false, Align::Left);
        if let Some((on, pending, id)) = switch {
            let sh = 22.0 * s;
            self.els.push(El::Switch { r: rf(wr - 38.0 * s, cy - sh / 2.0, wr, cy + sh / 2.0), on, id, pending });
        }
        let y = y + hh + 8.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y + 6.0 * s
    }

    /// Bottom of a detail view: separator + the "… Settings…" row.
    pub(super) fn cc_footer(&mut self, y: f32, ch: char, label: &str, id: u32) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let y = y + 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        let y = self.row(y + 6.0 * s, CC_W, ch, label, id);
        (CC_W, y + 8.0 * s)
    }

    pub(super) fn cc_label(&mut self, y: f32, t: &str) -> f32 {
        let s = self.s;
        self.text(rf(14.0 * s, y, CC_W * s - 14.0 * s, y + 16.0 * s), t, Font::SmallBold, true, Align::Left);
        y + 19.0 * s
    }

    pub(super) fn cc_note(&mut self, y: f32, t: &str) -> f32 {
        let s = self.s;
        self.text(rf(14.0 * s, y, CC_W * s - 14.0 * s, y + 18.0 * s), t, Font::Small, true, Align::Left);
        y + 24.0 * s
    }

    /// A list row: round icon (`on` = accent), title, optional subtitle and trailing glyph.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cc_row(&mut self, y: f32, id: u32, ch: char, on: bool, pending: bool, title: &str, sub: Option<&str>, trail: Option<char>) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = CC_ROW * s;
        let d = 26.0 * s;
        self.els.push(El::Row { r: rf(6.0 * s, y, CC_W * s - 6.0 * s, y + h), id });
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch, on, flat: false, wifi: None, id: 0, pending });
        let tx = p + d + 10.0 * s;
        let right = if trail.is_some() { wr - 22.0 * s } else { wr };
        match sub {
            Some(st) => {
                self.text(rf(tx, y + 2.0 * s, right, y + h / 2.0 + 3.0 * s), title, Font::Body, false, Align::Left);
                self.text(rf(tx, y + h / 2.0 + 1.0 * s, right, y + h - 2.0 * s), st, Font::Tiny, true, Align::Left);
            }
            None => self.text(rf(tx, y, right, y + h), title, Font::Body, false, Align::Left),
        }
        if let Some(t) = trail {
            self.glyph(rf(wr - 16.0 * s, y, wr, y + h), t, 12.0 * s, t != G_CHECK);
        }
        y + h
    }

    pub(super) fn cc_wifi(&mut self) -> (f32, f32) {
        let sw = self.wifi.present.then_some((self.wifi.radio_on, self.wifi_pending.is_some(), A_WIFI));
        let y = self.cc_header("Wi‑Fi", sw);
        if self.wfx.sheet.is_some() {
            return (CC_W, self.sheet_layout(y, CC_W));
        }
        let y = self.refused_note(y, CC_W, true);
        let y = self.wifi_list(y, CC_W);
        self.cc_footer(y, G_GEAR, "Wi‑Fi Settings…", A_WIFI_SETTINGS)
    }

    pub(super) fn cc_hotspot(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = self.hotspot.clone();
        let sw = h.as_ref().filter(|h| h.supported).map(|h| (h.on, self.hotspot_pending.is_some(), A_HOT));
        let mut y = self.cc_header("Mobile Hotspot", sw);
        if let Some(h) = h {
            if h.supported {
                let mut kv = vec![("Network Name", h.ssid.clone())];
                if h.on {
                    kv.push(("Devices", format!("{} of {} connected", h.clients, h.max)));
                }
                for (k, v) in kv {
                    self.text(rf(p, y, wr, y + 24.0 * s), k, Font::Body, false, Align::Left);
                    self.text(rf(p + 110.0 * s, y, wr, y + 24.0 * s), v, Font::Small, true, Align::Right);
                    y += 26.0 * s;
                }
            }
            if !h.note.is_empty() {
                y = self.cc_note(y, &h.note);
            }
        }
        self.cc_footer(y, G_GEAR, "Mobile Hotspot Settings…", A_HOT_SETTINGS)
    }

    pub(super) fn cc_focus(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let sw = self.focus.map(|on| (on, self.focus_pending.is_some(), A_FOCUS));
        let mut y = self.cc_header("Focus", sw);
        if self.focus.is_some() {
            for (i, m) in FOCUS_MINUTES.iter().enumerate() {
                let label = match m {
                    60 => "For 1 hour".to_string(),
                    m if m % 60 == 0 => format!("For {} hours", m / 60),
                    m => format!("For {m} minutes"),
                };
                y = self.row(y, CC_W, G_CLOCK, &label, A_FOCUS_FOR + i as u32);
            }
            y += 4.0 * s;
        } else if self.focus_loaded {
            y = self.cc_note(y, "Focus needs Windows 11 22H2 or later");
        }
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y = self.row(y + 6.0 * s, CC_W, G_BELL, "Notification Center…", A_NOTIF);
        (CC_W, self.row(y, CC_W, G_GEAR, "Notification Settings…", A_NOTIF_SETTINGS) + 8.0 * s)
    }

    pub(super) fn cc_display(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Display", None);
        match self.bright {
            Bright::Unsupported => y = self.cc_note(y + 2.0 * s, "This display’s brightness can’t be changed here"),
            b => {
                let v = if let Bright::Value(v) = b { Some(v) } else { None };
                self.els.push(El::Slider { r: rf(p, y + 4.0 * s, wr, y + 28.0 * s), v, ch: G_SUN, id: A_BRIGHT, dim: false });
                y += 36.0 * s;
            }
        }
        y = self.cc_row(y, A_DARK, G_DARK, self.dark, false, "Dark Mode", None, None);
        // Night Shift: a real toggle when Windows' Night light state could be read, else a link.
        match self.disp.night.clone() {
            Some(n) => y = self.cc_row(y, A_NIGHT, G_NIGHT, n.on, false, "Night Shift", Some(&display::night_subtitle(&n)), None),
            None if self.disp.night_loaded => y = self.cc_row(y, A_NIGHT, G_NIGHT, false, false, "Night Shift…", None, Some(G_OPEN)),
            None => {}
        }
        // HDR of this display, when it can do HDR.
        if let Some(h) = self.disp.displays.as_ref().and_then(|d| d.hdr.clone()) {
            let on = self.disp.hdr_pending.unwrap_or(h.on);
            let sub = if self.disp.hdr_failed { "Couldn’t switch HDR".to_string() } else { h.name.clone() };
            y = self.cc_row(y, A_HDR, G_HDR, on, self.disp.hdr_pending.is_some(), "HDR", Some(&sub), None);
        }
        self.cc_footer(y, G_GEAR, "Displays Settings…", A_DISPLAY_SETTINGS)
    }

    /// Screen Mirroring tile: lit + "Mirrored" / "Extended" while a second display is in use.
    pub(super) fn mirror_sub(&self) -> (bool, String) {
        let Some(d) = &self.disp.displays else { return (false, String::new()) };
        if d.count < 2 {
            return (false, "Off".into());
        }
        match self.disp.mode_pending.or(d.mode) {
            Some(Mode::Mirror) => (true, "Mirrored".into()),
            Some(Mode::Extend) => (true, "Extended".into()),
            Some(Mode::External) => (true, "External".into()),
            Some(Mode::BuiltIn) => (false, "Off".into()),
            // Three or more displays arranged by hand.
            None => (true, "On".into()),
        }
    }

    /// Label of a display mode (the laptop panel is "Built-in", else the main display).
    pub(super) fn mode_label(m: Mode, internal: bool) -> &'static str {
        match (m, internal) {
            (Mode::Mirror, _) => "Mirror Displays",
            (Mode::Extend, _) => "Extend",
            (Mode::BuiltIn, true) => "Built-in Display Only",
            (Mode::BuiltIn, false) => "Main Display Only",
            (Mode::External, true) => "External Display Only",
            (Mode::External, false) => "Second Display Only",
        }
    }

    /// One display-mode row: icon (accent when active) and title; dimmed and inert when `enabled` is false.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mode_row(&mut self, y: f32, id: u32, ch: char, title: &str, on: bool, pending: bool, enabled: bool) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = 36.0 * s;
        let d = 26.0 * s;
        self.els.push(El::Row { r: rf(6.0 * s, y, CC_W * s - 6.0 * s, y + h), id: if enabled { id } else { 0 } });
        // A disabled row draws its glyph dimmed (`pending` look) and its title secondary.
        self.els.push(El::Circle { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), ch, on: on && enabled, flat: false, wifi: None, id: 0, pending: pending || !enabled });
        let tx = p + d + 10.0 * s;
        self.text(rf(tx, y, wr - 22.0 * s, y + h), title, Font::Body, !enabled, Align::Left);
        // (The mode in use is marked by its accent circle alone, as macOS marks a choice in a
        // status menu; no tick.)
        y + h
    }

    /// Screen Mirroring (macOS): how the displays are used (Win+P) and the wireless displays nearby.
    pub(super) fn cc_mirror(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Screen Mirroring", None);
        if let Some(d) = self.disp.displays.clone() {
            let enabled = d.count >= 2;
            let cur = self.disp.mode_pending.or(d.mode);
            for (i, m) in Mode::ALL.into_iter().enumerate() {
                let ch = match m {
                    Mode::Mirror => G_DUPLICATE,
                    Mode::Extend => G_EXTEND,
                    Mode::BuiltIn => G_LAPTOP,
                    Mode::External => G_MONITOR,
                };
                let pending = self.disp.mode_pending == Some(m);
                y = self.mode_row(y, A_DMODE + i as u32, ch, Self::mode_label(m, d.internal), enabled && cur == Some(m), pending, enabled);
            }
            if !enabled {
                y = self.cc_note(y + 4.0 * s, "Connect a display to mirror or extend");
            } else if self.disp.mode_failed {
                y = self.cc_note(y + 4.0 * s, "Couldn’t change how the displays are used");
            } else {
                y += 4.0 * s;
            }
        }
        // Wireless displays (Miracast): listed here, connected through Windows' Cast flyout.
        // Not shown at all when Windows can't list them (the footer still opens the flyout).
        if !matches!(self.disp.sinks, Some(None)) {
            if self.disp.displays.is_some() {
                y += 2.0 * s;
                self.els.push(El::Sep(p, wr, y));
                y += 8.0 * s;
            }
            match self.disp.sinks.clone() {
                Some(Some(list)) if !list.is_empty() => {
                    y = self.cc_label(y, "Wireless Displays");
                    for (i, name) in list.iter().take(MAX_SINKS).enumerate() {
                        y = self.cc_row(y, A_SINK + i as u32, G_CAST, false, false, name, None, Some(G_OPEN));
                    }
                    y += 4.0 * s;
                }
                Some(_) => y = self.cc_note(y, "No wireless displays found"),
                None => y = self.cc_note(y, "Looking for wireless displays…"),
            }
        }
        y += 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        y = self.row(y + 6.0 * s, CC_W, G_CAST, "Connect to Wireless Display…", A_CAST);
        (CC_W, self.row(y, CC_W, G_GEAR, "Displays Settings…", A_DISPLAY_SETTINGS) + 8.0 * s)
    }
}
