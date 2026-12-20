//! Control Center's Bluetooth view: paired devices, Nearby Devices, pairing and the device sheets.

use super::scroll::List;
use super::*;

pub(super) fn bt_glyph(k: BtKind) -> char {
    match k {
        BtKind::Headphones => G_HEADPHONE,
        BtKind::Speaker => G_SPEAKERS,
        BtKind::Keyboard => G_KEYBOARD,
        BtKind::Mouse => G_MOUSE,
        BtKind::Gamepad => G_GAMEPAD,
        BtKind::Phone => G_PHONE,
        BtKind::Computer => G_PC,
        BtKind::Watch => G_WATCH,
        BtKind::Other => G_BT,
    }
}

/// A pairing code as people read it: digits spaced out, in two groups of three.
pub(super) fn group_code(code: &str) -> String {
    let spaced = |t: &str| t.chars().map(String::from).collect::<Vec<_>>().join("\u{2009}");
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        format!("{}\u{2002}\u{2002}{}", spaced(&code[..3]), spaced(&code[3..]))
    } else {
        spaced(code)
    }
}

/// Greedy word wrap by an estimated line length (text is laid out without measuring; each
/// line still ends in "…" if the estimate was short).
pub(super) fn wrap_words(t: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for w in t.split(' ') {
        if !cur.is_empty() && cur.chars().count() + 1 + w.chars().count() > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

impl Panel {
    /// macOS Bluetooth module: the switch, paired devices (click connects audio; right-click or a
    /// click on a connected device shows its actions), and "Nearby Devices" to pair, with the
    /// pairing sheets inline. Only the footer leads to Windows Settings.
    pub(super) fn cc_bluetooth(&mut self) -> (f32, f32) {
        let s = self.s;
        // Discovery follows what the view shows (radio on, no pairing running).
        self.bt_scan_sync();
        self.bt_near_rows.clear();
        let sw = self.bt.map(|on| (on, self.bt_pending.is_some(), A_BT));
        let mut y = self.cc_header("Bluetooth", sw);
        y = self.refused_note(y, CC_W, false);
        match (self.bt, self.bt_loaded) {
            (Some(true), _) => {
                match self.bt_list_ok {
                    // Listing takes a moment: the list animates in when it arrives.
                    None => {}
                    Some(false) => {
                        y = self.cc_note(y, "Couldn’t list your Bluetooth devices");
                        y = self.row(y - 4.0 * s, CC_W, G_RETRY, "Try Again", A_RETRY) + 6.0 * s;
                    }
                    // No paired devices: "Nearby Devices" below says what to do.
                    Some(true) if self.bt_devs.is_empty() => {}
                    Some(true) => {
                        y = self.cc_label(y, "Devices");
                        let devs: Vec<BtDev> = self.bt_devs.iter().take(BT_ROWS).cloned().collect();
                        let (slot, top, n) = (self.list_begin(List::Devices), y, devs.len());
                        for d in devs {
                            y = self.bt_dev_row(y, &d);
                        }
                        y = self.list_end(slot, CC_W, top, y, n, CC_ROW * s) + 6.0 * s;
                    }
                }
                y = self.bt_nearby(y);
            }
            (Some(false), _) => y = self.cc_note(y, "Turn on Bluetooth to use your devices"),
            (None, true) => y = self.cc_note(y, "No Bluetooth adapter"),
            (None, false) => {}
        }
        self.cc_footer(y, G_GEAR, "Bluetooth Settings…", A_BT_SETTINGS)
    }

    /// One paired device, plus its inline actions or forget confirm when open.
    pub(super) fn bt_dev_row(&mut self, y: f32, d: &BtDev) -> f32 {
        let s = self.s;
        let id = A_BTDEV + self.bt_rows.len() as u32;
        self.bt_rows.push(d.id.clone());
        let op = self.bt_ops.iter().find(|o| o.0 == d.id).map(|o| o.1);
        let sheet = self.bt_sheet.as_ref().filter(|(i, _)| *i == d.id).map(|x| x.1);
        let forgetting = sheet == Some(BtSheet::Forgetting);
        let sub = match (op, sheet) {
            (Some(true), _) => "Connecting…",
            (Some(false), _) => "Disconnecting…",
            (_, Some(BtSheet::Forgetting)) => "Forgetting…",
            (_, Some(BtSheet::ForgetFailed)) => "Couldn’t forget this device",
            _ if self.bt_failed.as_deref() == Some(d.id.as_str()) => "Couldn’t connect",
            // Mice, keyboards, phones: Windows connects them when they are turned on.
            _ if self.bt_hint.as_deref() == Some(d.id.as_str()) => "Turn it on to connect",
            _ if d.connected => "Connected",
            _ => "Not Connected",
        };
        let mut y = self.cc_row(y, id, bt_glyph(d.kind), op.unwrap_or(d.connected), op.is_some() || forgetting, &d.name, Some(sub), None);
        match sheet {
            Some(BtSheet::Actions) => {
                // Inline actions, lined up with the row's text (macOS: the device's context menu).
                let mut b: Vec<(String, Btn, u32)> = Vec::new();
                if d.audio {
                    b.push((if d.connected { "Disconnect" } else { "Connect" }.into(), Btn::Plain, A_BTS_CONNECT));
                }
                b.push(("Forget This Device…".into(), Btn::Plain, A_BTS_FORGET));
                self.buttons(y + 2.0 * s, 50.0 * s, &b, false);
                y += 36.0 * s;
            }
            Some(BtSheet::Forget) => {
                let name = d.name.clone();
                y = self.bt_card(
                    y + 2.0 * s,
                    None,
                    &format!("Forget “{name}”?"),
                    None,
                    None,
                    Some("You’ll need to pair it again to use it with this PC."),
                    None,
                    &[("Cancel".into(), Btn::Plain, A_BTS_SHEET_CANCEL), ("Forget Device".into(), Btn::Destructive, A_BTS_FORGET_OK)],
                );
            }
            _ => {}
        }
        y
    }

    /// "Nearby Devices": the spinner while searching, the pairing sheet, then the devices.
    pub(super) fn bt_nearby(&mut self, mut y: f32) -> f32 {
        let s = self.s;
        let wr = CC_W * s - 14.0 * s;
        self.text(rf(14.0 * s, y, wr - 24.0 * s, y + 16.0 * s), "Nearby Devices", Font::SmallBold, true, Align::Left);
        if let (true, Some(t0)) = (self.bt_spinning(), self.bt_scan) {
            let d = 15.0 * s;
            self.els.push(El::Spinner { r: rf(wr - d - 1.0 * s, y + 0.5 * s, wr - 1.0 * s, y + 0.5 * s + d), t0 });
        }
        y += 19.0 * s;
        let pair = self.bt_pair.clone();
        if let Some(p) = pair.as_ref().filter(|p| p.step != PairStep::Working) {
            y = self.bt_pair_card(y, p);
        }
        // The device being paired stays listed (with "Pairing…") even if discovery lost it.
        let mut rows: Vec<Nearby> = self.bt_near.iter().filter(|n| pair.as_ref().map(|p| p.step == PairStep::Working || p.id != n.id).unwrap_or(true)).take(BT_NEAR_ROWS).cloned().collect();
        if let Some(p) = pair.as_ref().filter(|p| p.step == PairStep::Working && !rows.iter().any(|n| n.id == p.id)) {
            rows.insert(0, Nearby { id: p.id.clone(), name: p.name.clone(), kind: p.kind });
            rows.truncate(BT_NEAR_ROWS);
        }
        if rows.is_empty() && pair.is_none() {
            if self.bt_scan_failed {
                y = self.cc_note(y, "Couldn’t search for devices");
            } else if !self.bt_spinning() {
                // HIG empty state: what's missing and how to fill it (the search goes on).
                y = self.cc_note(y, "Put a device in pairing mode to see it here");
            }
        }
        let (slot, top, count) = (self.list_begin(List::Nearby), y, rows.len());
        for n in rows {
            let id = A_BTNEAR + self.bt_near_rows.len() as u32;
            self.bt_near_rows.push(n.id.clone());
            let working = pair.as_ref().is_some_and(|p| p.id == n.id && p.step == PairStep::Working);
            y = self.cc_row(y, id, bt_glyph(n.kind), false, working, &n.name, working.then_some("Pairing…"), None);
        }
        self.list_end(slot, CC_W, top, y, count, CC_ROW * s) + 4.0 * s
    }

    /// The pairing sheet: compare a code, show a code to type, enter a PIN, or the failure.
    pub(super) fn bt_pair_card(&mut self, y: f32, p: &BtPair) -> f32 {
        let name = p.name.as_str();
        // In sentences the name wraps as one word.
        let nb = name.replace(' ', "\u{a0}");
        let g = Some(bt_glyph(p.kind));
        let cancel = ("Cancel".to_string(), Btn::Plain, A_BTS_PAIR_CANCEL);
        match &p.step {
            PairStep::Confirm(code) => self.bt_card(
                y,
                g,
                name,
                Some("Pairing Request"),
                Some(&group_code(code)),
                Some(&format!("Does the code “{code}” match the one on {nb}?")),
                None,
                &[cancel, ("Pair".into(), Btn::Prominent, A_BTS_PAIR)],
            ),
            PairStep::Display(code) => self.bt_card(y, g, name, Some("Pairing Request"), Some(&group_code(code)), Some(&format!("Type {code} on {nb}, then press Return.")), None, &[cancel]),
            PairStep::Pin(pin) => {
                let ok = if pin.is_empty() { Btn::Disabled } else { Btn::Prominent };
                self.bt_card(y, g, name, Some("Pairing Request"), None, Some(&format!("Enter the PIN for {nb}.")), Some(pin), &[cancel, ("Pair".into(), ok, if pin.is_empty() { 0 } else { A_BTS_PAIR })])
            }
            PairStep::Failed(f) => {
                let why = match f {
                    Fail::Timeout => "The code wasn’t confirmed in time.",
                    Fail::Auth => "The code or PIN didn’t match.",
                    Fail::Denied => "Windows didn’t allow pairing with it.",
                    Fail::Unsupported => "It pairs in a way only Windows Settings supports.",
                    Fail::NotReady | Fail::Other => "Make sure it’s on, nearby and ready to pair.",
                };
                let next = if *f == Fail::Unsupported { ("Bluetooth Settings…".to_string(), Btn::Prominent, A_BTS_SETTINGS) } else { ("Try Again".to_string(), Btn::Prominent, A_BTS_RETRY) };
                self.bt_card(y, g, &format!("Couldn’t pair with {nb}"), None, None, Some(why), None, &[cancel, next])
            }
            PairStep::Working => y,
        }
    }

    /// An inline sheet card: optional device glyph, title (+ subtitle), a large code, a message
    /// (wrapped), a PIN field and trailing buttons (the default one last, HIG).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bt_card(&mut self, y: f32, glyph: Option<char>, title: &str, sub: Option<&str>, code: Option<&str>, msg: Option<&str>, field: Option<&str>, buttons: &[(String, Btn, u32)]) -> f32 {
        let s = self.s;
        let (l, r) = (10.0 * s, CC_W * s - 10.0 * s);
        let (il, ir) = (l + 12.0 * s, r - 12.0 * s);
        let top = y + 2.0 * s;
        // The card goes under its content: reserve its slot, size it at the end.
        let slot = self.els.len();
        self.els.push(El::Card(rf(l, top, r, top)));
        let mut cy = top + 12.0 * s;
        match glyph {
            Some(ch) => {
                let d = 28.0 * s;
                self.els.push(El::Circle { r: rf(il, cy, il + d, cy + d), ch, on: false, flat: false, wifi: None, id: 0, pending: false });
                let tx = il + d + 10.0 * s;
                match sub {
                    Some(st) => {
                        self.text(rf(tx, cy - 1.0 * s, ir, cy + 16.0 * s), title, Font::BodyBold, false, Align::Left);
                        self.text(rf(tx, cy + 14.0 * s, ir, cy + 29.0 * s), st, Font::Tiny, true, Align::Left);
                    }
                    None => {
                        // Up to two lines, centred on the icon.
                        let lines: Vec<String> = wrap_words(title, (((ir - tx) / s) / 7.0) as usize).into_iter().take(2).collect();
                        let th = 18.0 * s * lines.len() as f32;
                        let mut ty = cy + (d - th) / 2.0;
                        for line in lines {
                            self.text(rf(tx, ty, ir, ty + 18.0 * s), line, Font::BodyBold, false, Align::Left);
                            ty += 18.0 * s;
                        }
                        cy = cy.max(ty - d);
                    }
                }
                cy += d + 10.0 * s;
            }
            None => {
                for line in wrap_words(title, (((ir - il) / s) / 7.0) as usize).into_iter().take(2) {
                    self.text(rf(il, cy, ir, cy + 18.0 * s), line, Font::BodyBold, false, Align::Left);
                    cy += 18.0 * s;
                }
                cy += 4.0 * s;
            }
        }
        if let Some(c) = code {
            self.els.push(El::Card(rf(il, cy, ir, cy + 40.0 * s)));
            self.text(rf(il, cy, ir, cy + 40.0 * s), c, Font::Title, false, Align::Center);
            cy += 48.0 * s;
        }
        if let Some(m) = msg {
            // Callout (12 DIP) averages under 6 DIP per character in Segoe UI Variable.
            let per_line = (((ir - il) / s) / 5.8).max(10.0) as usize;
            for line in wrap_words(m, per_line) {
                self.text(rf(il, cy, ir, cy + 16.0 * s), line, Font::Small, true, Align::Left);
                cy += 16.0 * s;
            }
            cy += 8.0 * s;
        }
        if let Some(f) = field {
            let (t, empty) = if f.is_empty() { ("PIN".to_string(), true) } else { (f.to_string(), false) };
            self.els.push(El::Button { r: rf(il, cy, ir, cy + 28.0 * s), t, style: Btn::Field { empty }, id: 0 });
            cy += 38.0 * s;
        }
        if !buttons.is_empty() {
            self.buttons(cy, ir, buttons, true);
            cy += 26.0 * s;
        }
        let bottom = cy + 12.0 * s;
        self.els[slot] = El::Card(rf(l, top, r, bottom));
        bottom + 8.0 * s
    }

    /// A row of push buttons at `y`: from `x` to the right, or ending at `x` (`trailing`).
    pub(super) fn buttons(&mut self, y: f32, x: f32, list: &[(String, Btn, u32)], trailing: bool) {
        let s = self.s;
        let (h, gap) = (26.0 * s, 8.0 * s);
        // Body text averages ~6.6 DIP per character; at least 76 DIP wide (HIG: comfortable hits).
        let widths: Vec<f32> = list.iter().map(|(t, _, _)| (t.chars().count() as f32 * 6.6 + 28.0).max(76.0) * s).collect();
        let total: f32 = widths.iter().sum::<f32>() + gap * (list.len().saturating_sub(1)) as f32;
        let mut bx = if trailing { x - total } else { x };
        for ((t, style, id), w) in list.iter().zip(widths) {
            self.els.push(El::Button { r: rf(bx, y, bx + w, y + h), t: t.clone(), style: *style, id: *id });
            bx += w + gap;
        }
    }

    // ------------------------------------------------------------ Bluetooth: state

    /// Discovery runs exactly while it is wanted: the Bluetooth view is open, the radio is on
    /// and no pairing runs (inquiry slows pairing down).
    pub(super) fn bt_scan_sync(&mut self) {
        if self.offscreen {
            return;
        }
        let pairing = self.bt_pair.as_ref().is_some_and(|p| !matches!(p.step, PairStep::Failed(_)));
        let want = self.open && self.kind == Some(PanelKind::Control) && self.view == CcView::Bluetooth && self.bt == Some(true) && !pairing;
        if want && self.bt_scan.is_none() {
            btpair::scan(true);
            self.bt_scan = Some(Instant::now());
            self.bt_scan_failed = false;
            // The spinner steps on its own timer (armed once the view is laid out: `arm_spin`).
        } else if !want && self.bt_scan.is_some() {
            btpair::scan(false);
            self.bt_scan = None;
            // Radio off / view left: the list is stale (while pairing it stays as it was).
            if !pairing {
                self.bt_near.clear();
            }
        }
    }

    pub(super) fn bt_spinning(&self) -> bool {
        !self.bt_scan_failed && self.bt_scan.is_some_and(|t| t.elapsed().as_secs_f32() < BT_SPIN_SECS)
    }

    /// Stop discovery and any pairing, drop the sheets (view left / panel closed).
    pub(super) fn bt_reset(&mut self) {
        if !self.offscreen {
            if self.bt_scan.is_some() {
                btpair::scan(false);
            }
            if let Some(p) = &self.bt_pair {
                if !matches!(p.step, PairStep::Failed(_)) {
                    btpair::cancel(Some(p.seq));
                }
            }
        }
        self.bt_scan = None;
        self.bt_scan_failed = false;
        self.bt_pair = None;
        self.bt_sheet = None;
        self.bt_forget_at = None;
        self.bt_hint = None;
        self.bt_near.clear();
    }

    /// Esc: close the open Bluetooth sheet (cancelling a pairing). false = nothing open.
    pub(super) fn bt_dismiss(&mut self) -> bool {
        if let Some(p) = self.bt_pair.take() {
            if !matches!(p.step, PairStep::Failed(_)) {
                btpair::cancel(Some(p.seq));
            }
            return true;
        }
        if self.bt_sheet.as_ref().is_some_and(|(_, s)| *s != BtSheet::Forgetting) {
            self.bt_sheet = None;
            return true;
        }
        false
    }

    /// A `btpair` result. true = the view must be rebuilt.
    pub(super) fn bt_event(&mut self, ev: btpair::Event) -> bool {
        match ev {
            btpair::Event::Nearby(list) => {
                if self.bt_scan.is_none() {
                    return false;
                }
                match list {
                    Some(l) => {
                        self.bt_near = l;
                        self.bt_scan_failed = false;
                    }
                    None => self.bt_scan_failed = true,
                }
                self.view == CcView::Bluetooth
            }
            btpair::Event::Prompt { seq, prompt } => {
                let Some(p) = self.bt_pair.as_mut().filter(|p| p.seq == seq) else { return false };
                p.step = match prompt {
                    Prompt::Confirm(c) => PairStep::Confirm(c),
                    Prompt::Display(c) => PairStep::Display(c),
                    Prompt::Pin => PairStep::Pin(String::new()),
                };
                // Return answers the sheet (its default button), not a stale focus ring.
                self.kbd_focus = None;
                true
            }
            btpair::Event::Paired { seq, result } => {
                let Some(p) = self.bt_pair.as_mut().filter(|p| p.seq == seq) else { return false };
                match result {
                    PairResult::Paired => {
                        // The paired-device watcher lists it under "Devices" now.
                        let id = p.id.clone();
                        self.bt_near.retain(|n| n.id != id);
                        self.bt_pair = None;
                    }
                    // Our own cancel was dropped already: this one came from the device.
                    PairResult::Canceled => p.step = PairStep::Failed(Fail::Other),
                    PairResult::Failed(f) => p.step = PairStep::Failed(f),
                }
                true
            }
            btpair::Event::Forgot { id, ok } => {
                match &mut self.bt_sheet {
                    Some((i, s)) if *i == id => {
                        if ok {
                            self.bt_sheet = None;
                        } else {
                            *s = BtSheet::ForgetFailed;
                        }
                    }
                    _ => return false,
                }
                true
            }
        }
    }

    /// The device id behind a pressed Bluetooth row (paired or nearby).
    pub(super) fn bt_row_at(&self, id: u32) -> Option<String> {
        if (A_BTDEV..A_BTNEAR).contains(&id) {
            self.bt_rows.get((id - A_BTDEV) as usize).cloned()
        } else if (A_BTNEAR..A_BTS_PAIR_CANCEL).contains(&id) {
            self.bt_near_rows.get((id - A_BTNEAR) as usize).cloned()
        } else {
            None
        }
    }

    pub(super) fn bt_start_pair(&mut self, id: String, name: String, kind: BtKind) {
        let seq = btpair::pair(id.clone());
        self.bt_pair = Some(BtPair { seq, id, name, kind, step: PairStep::Working });
    }

    /// Connect / disconnect Bluetooth audio (the KS request, see `devices`).
    pub(super) fn bt_toggle_audio(&mut self, d: &BtDev) {
        if self.bt_ops.iter().any(|o| o.0 == d.id) {
            return;
        }
        self.bt_failed = None;
        self.bt_ops.push((d.id.clone(), !d.connected, Instant::now()));
        devices::bt_connect(d.id.clone(), !d.connected);
        self.want_refresh = Some(BT_OP_TIMEOUT_MS);
    }

    /// Clicks in the Bluetooth view: device rows and the sheets' buttons.
    pub(super) fn bt_click(&mut self, g: &Gfx, pal: &Palette, n: u32) -> Option<Ext> {
        match n {
            n if n < A_BTNEAR => {
                let dev_id = self.pressed_bt.take()?;
                let d = self.bt_devs.iter().find(|d| d.id == dev_id)?.clone();
                // A click on another row closes the open sheet and hint.
                if self.bt_sheet.as_ref().is_some_and(|(i, s)| *i != d.id && *s != BtSheet::Forgetting) {
                    self.bt_sheet = None;
                }
                if self.bt_sheet.as_ref().is_some_and(|(i, s)| *i == d.id && *s == BtSheet::Forgetting) {
                    return None;
                }
                self.bt_hint = None;
                if d.audio {
                    self.bt_sheet = None;
                    self.bt_toggle_audio(&d);
                } else if d.connected {
                    // No public connect / disconnect for mice, keyboards or phones: show what
                    // can be done (Forget) instead of leaving for Settings.
                    let open = self.bt_sheet.as_ref().is_some_and(|(i, _)| *i == d.id);
                    self.bt_sheet = (!open).then(|| (d.id.clone(), BtSheet::Actions));
                } else {
                    self.bt_sheet = None;
                    self.bt_hint = Some(d.id.clone());
                }
            }
            n if n < A_BTS_PAIR_CANCEL => {
                let id = self.pressed_bt.take()?;
                // One pairing at a time (a failed one may be replaced).
                if self.bt_pair.as_ref().is_some_and(|p| !matches!(p.step, PairStep::Failed(_))) {
                    return None;
                }
                let dev = self.bt_near.iter().find(|x| x.id == id)?.clone();
                self.bt_sheet = None;
                self.bt_hint = None;
                self.bt_start_pair(dev.id, dev.name, dev.kind);
            }
            A_BTS_PAIR_CANCEL => {
                if let Some(p) = self.bt_pair.take() {
                    if !matches!(p.step, PairStep::Failed(_)) {
                        btpair::cancel(Some(p.seq));
                    }
                }
            }
            A_BTS_PAIR => {
                let p = self.bt_pair.as_mut()?;
                match &p.step {
                    PairStep::Confirm(_) => btpair::respond(p.seq, true, None),
                    PairStep::Pin(pin) if !pin.is_empty() => btpair::respond(p.seq, true, Some(pin.clone())),
                    _ => return None,
                }
                p.step = PairStep::Working;
            }
            A_BTS_RETRY => {
                let p = self.bt_pair.clone()?;
                self.bt_start_pair(p.id, p.name, p.kind);
            }
            A_BTS_SETTINGS => {
                self.bt_pair = None;
                return Some(Ext::Uri("ms-settings:bluetooth"));
            }
            A_BTS_CONNECT => {
                let (id, _) = self.bt_sheet.take()?;
                let d = self.bt_devs.iter().find(|d| d.id == id)?.clone();
                self.bt_toggle_audio(&d);
            }
            A_BTS_FORGET => {
                if let Some((_, s)) = &mut self.bt_sheet {
                    *s = BtSheet::Forget;
                }
            }
            A_BTS_FORGET_OK => {
                let (id, s) = self.bt_sheet.as_mut()?;
                *s = BtSheet::Forgetting;
                btpair::forget(devices::device_ids(id), id.clone());
                // One-shot: if Windows never answers, the sheet doesn't stay up.
                self.bt_forget_at = Some(Instant::now());
                if !self.offscreen {
                    unsafe {
                        SetTimer(Some(self.fg), FORGET_TIMER, BT_FORGET_MS, Some(post_async));
                    }
                }
            }
            A_BTS_SHEET_CANCEL => self.bt_sheet = None,
            _ => return None,
        }
        self.relayout(g, pal);
        None
    }

    /// Right-click on a paired device: its actions (Connect / Disconnect, Forget This Device…).
    pub(super) fn bt_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        let id = self.hit(x, y)?;
        if !(A_BTDEV..A_BTNEAR).contains(&id) {
            return None;
        }
        let dev = self.bt_rows.get((id - A_BTDEV) as usize)?.clone();
        self.pressed = None;
        self.bt_hint = None;
        self.bt_sheet = match &self.bt_sheet {
            Some((_, BtSheet::Forgetting)) => return None,
            Some((i, BtSheet::Actions)) if *i == dev => None,
            _ => Some((dev, BtSheet::Actions)),
        };
        self.relayout(g, pal);
        None
    }

    /// Keys for the pairing sheet: digits and Backspace edit the PIN, Return presses the
    /// default button. None = not ours.
    pub(super) fn bt_key(&mut self, g: &Gfx, pal: &Palette, vk: u16) -> Option<Option<Ext>> {
        if self.view != CcView::Bluetooth || self.kind != Some(PanelKind::Control) {
            return None;
        }
        let ret = VIRTUAL_KEY(vk) == VK_RETURN && self.kbd_focus.is_none();
        let step = self.bt_pair.as_ref()?.step.clone();
        match step {
            PairStep::Pin(mut pin) => {
                let digit = match vk {
                    0x30..=0x39 => Some((b'0' + (vk - 0x30) as u8) as char),
                    0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
                    _ => None,
                };
                if let Some(c) = digit {
                    if pin.len() < 16 {
                        pin.push(c);
                    }
                } else if vk == 0x08 {
                    pin.pop();
                } else if ret {
                    return Some(self.bt_click(g, pal, A_BTS_PAIR));
                } else {
                    return None;
                }
                if let Some(p) = self.bt_pair.as_mut() {
                    p.step = PairStep::Pin(pin);
                }
                self.relayout(g, pal);
                Some(None)
            }
            PairStep::Confirm(_) if ret => Some(self.bt_click(g, pal, A_BTS_PAIR)),
            PairStep::Failed(f) if ret => Some(self.bt_click(g, pal, if f == Fail::Unsupported { A_BTS_SETTINGS } else { A_BTS_RETRY })),
            _ => None,
        }
    }
}
