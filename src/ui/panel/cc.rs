//! Control Center: the module grid and the Hotspot, Focus, Display, Screen Mirroring and Sound detail views.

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

    /// The module grid (macOS Control Center): connectivity + Focus + two small tiles, then
    /// Display, Sound and Now Playing at full width.
    pub(super) fn cc_main(&mut self) -> (f32, f32) {
        let s = self.s;
        let w = CC_W;
        let p = 12.0 * s;
        let gap = 10.0 * s;
        let cw = (w * s - p * 2.0 - gap) / 2.0;
        let u = (cw - gap) / 2.0;
        let mut y = p;

        // ---- connectivity (left, 2 units tall): Wi‑Fi, Bluetooth, Mobile Hotspot
        let hc = 2.0 * u + gap;
        self.els.push(El::Card(rf(p, y, p + cw, y + hc)));
        let (wifi_sub, bt_sub, hot_sub) = (self.wifi_sub(), self.bt_sub(), self.hot_sub());
        let hot_on = self.hotspot.as_ref().map(|h| h.on).unwrap_or(false);
        let items: [(char, &str, String, bool, bool, u32, u32); 3] = [
            (G_WIFI, "Wi‑Fi", wifi_sub, self.wifi.present && self.wifi.radio_on, self.wifi_pending.is_some(), A_WIFI, A_WIFI_MORE),
            (G_BT, "Bluetooth", bt_sub, self.bt == Some(true), self.bt_pending.is_some(), A_BT, A_BT_MORE),
            (G_HOTSPOT, "Mobile Hotspot", hot_sub, hot_on, self.hotspot_pending.is_some(), A_HOT, A_HOT_MORE),
        ];
        let rh = (hc - 12.0 * s) / 3.0;
        for (i, (ch, title, sub, on, pending, toggle, more)) in items.into_iter().enumerate() {
            let ry = y + 6.0 * s + i as f32 * rh;
            self.cc_item(rf(p + 4.0 * s, ry, p + cw - 4.0 * s, ry + rh), ch, title, sub, on, pending, toggle, more);
        }

        // ---- right: Focus (wide), Dark Mode + Screen Mirroring (small)
        let x0 = p + cw + gap;
        self.els.push(El::Card(rf(x0, y, x0 + cw, y + u)));
        let focus_sub = match (self.focus, self.focus_loaded) {
            (Some(true), _) => "On",
            (Some(false), _) => "Off",
            (None, true) => "Notifications…",
            (None, false) => "",
        };
        let fr = rf(x0 + 4.0 * s, y + 4.0 * s, x0 + cw - 4.0 * s, y + u - 4.0 * s);
        self.cc_item(fr, G_MOON, "Focus", focus_sub.into(), self.focus == Some(true), self.focus_pending.is_some(), A_FOCUS, A_FOCUS_MORE);
        let ys = y + u + gap;
        let (mirror_on, _) = self.mirror_sub();
        let tiles: [(char, [&str; 2], bool, u32); 2] = [(G_DARK, ["Dark", "Mode"], self.dark, A_DARK), (G_MIRROR, ["Screen", "Mirroring"], mirror_on, A_MIRROR)];
        for (k, (ch, label, on, id)) in tiles.into_iter().enumerate() {
            let bx = x0 + k as f32 * (u + gap);
            self.els.push(El::Card(rf(bx, ys, bx + u, ys + u)));
            self.els.push(El::Row { r: rf(bx + 3.0 * s, ys + 3.0 * s, bx + u - 3.0 * s, ys + u - 3.0 * s), id });
            // macOS 1×1 control: a round toggle (glass off, accent on) over a two-line label.
            // The state lives in the toggle; Screen Mirroring's display mode is in its view.
            let d = 32.0 * s;
            let cx = bx + (u - d) / 2.0;
            let cy = ys + 6.0 * s;
            self.els.push(El::Circle { r: rf(cx, cy, cx + d, cy + d), ch, on, flat: false, wifi: None, id: 0, pending: false });
            // (The boxes overlap so descenders are never clipped.)
            for (k, t) in label.into_iter().enumerate() {
                let ty = cy + d + 2.0 * s + k as f32 * 12.5 * s;
                self.text(rf(bx + 2.0 * s, ty, bx + u - 2.0 * s, ty + 15.0 * s), t, Font::Tiny, false, Align::Center);
            }
        }
        y += hc + gap;
        y = self.refused_cards(y);

        // ---- Display, Sound
        let bright = match self.bright {
            Bright::Value(v) => Some(v),
            _ => None,
        };
        let bnote = (self.bright == Bright::Unsupported).then_some("Not Supported");
        y = self.cc_slider_card(y, "Display", A_DISPLAY_MORE, A_BRIGHT, bright, G_SUN, false, bnote, None);
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        let vnote = self.vol.is_none().then_some("No Output Device");
        let out = self.outputs.iter().find(|o| o.default).map(|o| out_glyph(o.kind)).unwrap_or(G_SPEAKERS);
        y = self.cc_slider_card(y, "Sound", A_SOUND_MORE, A_VOL, self.vol.map(|v| v.0), if muted { G_MUTE } else { G_VOL }, muted, vnote, Some(out));

        // ---- Now Playing
        y = self.cc_media(y);
        (w, y - gap + p)
    }

    /// Display / Sound module: title (opens the detail, with a chevron) and a slider; Sound gets
    /// an output button at the slider's end (macOS: the AirPlay audio button).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn cc_slider_card(&mut self, y: f32, title: &str, more: u32, id: u32, v: Option<f32>, ch: char, dim: bool, note: Option<&str>, output: Option<char>) -> f32 {
        let s = self.s;
        let p = 12.0 * s;
        let full = CC_W * s - p;
        let hs = 64.0 * s;
        self.els.push(El::Card(rf(p, y, full, y + hs)));
        self.els.push(El::Row { r: rf(p + 4.0 * s, y + 4.0 * s, full - 4.0 * s, y + 26.0 * s), id: more });
        self.text(rf(p + 12.0 * s, y + 5.0 * s, full - 30.0 * s, y + 25.0 * s), title, Font::SmallBold, false, Align::Left);
        if let Some(n) = note {
            self.text(rf(p + 12.0 * s, y + 5.0 * s, full - 28.0 * s, y + 25.0 * s), n, Font::Tiny, true, Align::Right);
        }
        self.glyph(rf(full - 26.0 * s, y + 5.0 * s, full - 10.0 * s, y + 25.0 * s), G_RIGHT, 10.0 * s, true);
        let sr = if output.is_some() { full - 42.0 * s } else { full - 10.0 * s };
        self.els.push(El::Slider { r: rf(p + 10.0 * s, y + 31.0 * s, sr, y + 55.0 * s), v, ch, id, dim });
        if let Some(g) = output {
            let d = 26.0 * s;
            let cx = full - 8.0 * s - d;
            self.els.push(El::Circle { r: rf(cx, y + 43.0 * s - d / 2.0, cx + d, y + 43.0 * s + d / 2.0), ch: g, on: false, flat: true, wifi: None, id: A_OUTPUT, pending: false });
        }
        y + hs + 10.0 * s
    }

    pub(super) fn cc_media(&mut self, y: f32) -> f32 {
        let s = self.s;
        let p = 12.0 * s;
        let full = CC_W * s - p;
        let hm = 64.0 * s;
        let d = 30.0 * s;
        self.els.push(El::Card(rf(p, y, full, y + hm)));
        let tx = p + 64.0 * s;
        let tr = full - 10.0 * s - 3.0 * (d + 2.0 * s) - 6.0 * s;
        // The artwork and the title are one button: the player comes to the front.
        if self.media.as_ref().is_some_and(|m| !m.app_id.is_empty()) {
            self.els.push(El::Row { r: rf(p + 5.0 * s, y + 5.0 * s, tr + 2.0 * s, y + hm - 5.0 * s), id: A_PLAYER });
        }
        self.els.push(El::Art(rf(p + 10.0 * s, y + 10.0 * s, p + 54.0 * s, y + 54.0 * s)));
        match self.media.clone() {
            Some(m) => {
                let title = if m.title.is_empty() { m.app.clone() } else { m.title.clone() };
                let sub = match (m.artist.is_empty(), m.app.is_empty()) {
                    (false, false) => format!("{} · {}", m.artist, m.app),
                    (false, true) => m.artist.clone(),
                    (true, _) => m.app.clone(),
                };
                self.text(rf(tx, y + 13.0 * s, tr, y + 31.0 * s), title, Font::BodyBold, false, Align::Left);
                self.text(rf(tx, y + 31.0 * s, tr, y + 48.0 * s), sub, Font::Small, true, Align::Left);
            }
            None if self.media_loaded => self.text(rf(tx, y, tr, y + hm), "Not Playing", Font::BodyBold, true, Align::Left),
            None => {}
        }
        let playing = self.media.as_ref().map(|m| m.playing).unwrap_or(false);
        let play = if playing { G_PAUSE } else { G_PLAY };
        // Nothing playing, or the player has no such command now (a radio stream: no next): the
        // button is dimmed and does nothing (HIG: disabled controls look disabled instead of
        // silently failing).
        let can = self.media.as_ref().map(|m| m.can);
        let buttons = [(G_PREV, A_PREV, can.is_some_and(|c| c.prev)), (play, A_PLAY, can.is_some_and(|c| c.play)), (G_NEXT, A_NEXT, can.is_some_and(|c| c.next))];
        for (k, (ch, id, live)) in buttons.into_iter().enumerate() {
            let cx = full - 8.0 * s - (3 - k) as f32 * (d + 2.0 * s);
            let cy = y + (hm - d) / 2.0;
            self.els.push(El::Circle { r: rf(cx, cy, cx + d, cy + d), ch, on: false, flat: true, wifi: None, id: if live { id } else { 0 }, pending: !live });
        }
        y + hm + 10.0 * s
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

    pub(super) fn cc_sound(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Sound", None);
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        self.els.push(El::Slider { r: rf(p, y + 4.0 * s, wr, y + 28.0 * s), v: self.vol.map(|v| v.0), ch: if muted { G_MUTE } else { G_VOL }, id: A_VOL, dim: muted });
        y += 38.0 * s;
        if self.outputs_loaded {
            y = self.cc_label(y, "Output");
            if self.outputs.is_empty() {
                y = self.cc_note(y, "No output devices");
            }
            let outs: Vec<AudioOut> = self.outputs.iter().take(8).cloned().collect();
            for o in outs {
                let id = A_OUT + self.out_rows.len() as u32;
                self.out_rows.push(o.id.clone());
                let pending = self.out_pending.as_deref() == Some(o.id.as_str());
                let failed = self.out_failed.as_deref() == Some(o.id.as_str());
                // macOS marks the output in use by its accent circle alone (no tick).
                let on = (o.default && self.out_pending.is_none()) || pending;
                y = self.cc_row(y, id, out_glyph(o.kind), on, pending, &o.name, failed.then_some("Couldn’t switch"), None);
            }
            y += 4.0 * s;
        }
        self.cc_footer(y, G_GEAR, "Sound Settings…", A_SOUND_SETTINGS)
    }
}
