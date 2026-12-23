//! Pointer and keyboard input of the panels (hit-tests, slider drags, clicks).

use super::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;

impl Panel {
    // ------------------------------------------------------------ input

    /// Interactive glass: over the panel the Liquid Glass light turns toward the pointer and
    /// catches the rim near it, and a press blooms where it lands (nothing without Liquid Glass).
    pub fn light(&self, msg: u32, x: f32, y: f32) {
        let inside = msg != WM_MOUSELEAVE && self.inside(x, y);
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            if msg == WM_MOUSEMOVE {
                // A leave once the pointer is gone, so the light fades out.
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.fg, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
            }
        }
        let down = match msg {
            WM_LBUTTONDOWN => true,
            WM_MOUSEMOVE => (unsafe { GetKeyState(VK_LBUTTON.0 as i32) }) < 0,
            _ => false,
        };
        self.host.pointer(inside.then_some((pt.x, pt.y)), down && inside);
    }

    pub(super) fn local(&self, x: f32, y: f32) -> (f32, f32) {
        (x - self.margin, y - self.margin)
    }

    pub(super) fn hit(&self, x: f32, y: f32) -> Option<u32> {
        let (x, y) = self.local(x, y);
        scroll::hit(&self.els, x, y)
    }

    pub fn inside(&self, x: f32, y: f32) -> bool {
        let (x, y) = self.local(x, y);
        x >= 0.0 && y >= 0.0 && x <= self.w && y <= self.h
    }

    /// Slider rect + current value (only sliders that have a value can be dragged).
    pub(super) fn slider(&self, id: u32) -> Option<(D2D_RECT_F, f32)> {
        self.els.iter().find_map(|e| match e {
            El::Slider { r, id: i, v: Some(v), .. } if *i == id => Some((*r, *v)),
            _ => None,
        })
    }

    pub(super) fn start_drag(&mut self, id: u32, grab: f32, x: f32) {
        self.drag = Some(id);
        self.grab = grab;
        self.drag_pending = None;
        self.drag_last = Some(Instant::now());
        self.drag_to(id, x);
    }

    /// Keyboard in a panel: Tab / Shift+Tab move the focus ring, Space / Return press the
    /// focused control, ←/→ step a slider by 1/16 (the macOS volume step). In the calendar
    /// ←/→ and Page Up / Page Down turn the months.
    pub fn on_key(&mut self, g: &Gfx, pal: &Palette, vk: u16, shift: bool) -> Option<Ext> {
        if let Some(ext) = self.bt_key(g, pal, vk) {
            return ext;
        }
        // A Wi‑Fi sheet / menu: Return joins, Tab moves between its fields and buttons.
        if let Some(r) = self.wifi_key(g, pal, vk, shift) {
            return r;
        }
        // Edit Controls: ←/→ move the module, Delete takes it out.
        if self.edit_key(g, pal, VIRTUAL_KEY(vk)) {
            return None;
        }
        if self.kind == Some(PanelKind::Notifications) {
            if let Some(r) = self.nc_key(g, pal, vk) {
                return r;
            }
        }
        let ids: Vec<(D2D_RECT_F, u32)> = self.els.iter().filter_map(|e| e.rect_id()).collect();
        if ids.is_empty() {
            return None;
        }
        let cur = self.kbd_focus.and_then(|f| ids.iter().position(|(_, id)| *id == f));
        match VIRTUAL_KEY(vk) {
            VK_LEFT | VK_RIGHT | VK_PRIOR | VK_NEXT if self.kind == Some(PanelKind::Calendar) => {
                self.cal_offset += if matches!(VIRTUAL_KEY(vk), VK_LEFT | VK_PRIOR) { -1 } else { 1 };
                self.relayout(g, pal);
                None
            }
            VK_TAB | VK_DOWN | VK_UP => {
                let back = shift || VIRTUAL_KEY(vk) == VK_UP;
                let n = ids.len() as i32;
                let i = match cur {
                    Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
                    None => if back { n - 1 } else { 0 },
                };
                let id = ids[i as usize].1;
                self.kbd_focus = Some(id);
                self.list_follow_focus(id);
                self.render(g, pal);
                None
            }
            VK_LEFT | VK_RIGHT if self.np_key(g, pal, VIRTUAL_KEY(vk) == VK_LEFT) => None,
            VK_LEFT | VK_RIGHT => {
                let id = self.kbd_focus?;
                if id == A_MODE {
                    // Power Mode (segmented): ←/→ pick the neighbouring mode.
                    let cur = self.mode?.unwrap_or(1);
                    let i = if VIRTUAL_KEY(vk) == VK_LEFT { cur.saturating_sub(1) } else { (cur + 1).min(2) };
                    if self.mode == Some(Some(i)) {
                        return None;
                    }
                    self.mode = Some(Some(i));
                    controls::set_power_mode(i);
                    self.relayout(g, pal);
                    return None;
                }
                let (r, v) = self.slider(id)?;
                let step = if VIRTUAL_KEY(vk) == VK_LEFT { -slider::STEP } else { slider::STEP };
                let x = knob_x(&r, (v + step).clamp(0.0, 1.0)) + self.margin;
                self.grab = 0.0;
                self.drag_to(id, x);
                self.relayout_values(g, pal);
                None
            }
            VK_SPACE | VK_RETURN => {
                let id = self.kbd_focus?;
                // (Scrolled away with the wheel meanwhile: it comes back first.)
                self.list_follow_focus(id);
                let (r, _) = scroll::find(&self.els, id)?;
                // Power Mode: a click at the centre would always pick "Automatic"; ←/→ choose.
                if self.slider(id).is_some() || id == A_MODE || id == playing::A_SCRUB {
                    return None;
                }
                let (x, y) = ((r.left + r.right) / 2.0 + self.margin, (r.top + r.bottom) / 2.0 + self.margin);
                self.on_down(g, pal, x, y);
                let ext = self.on_up(g, pal, x, y);
                self.render(g, pal);
                ext
            }
            _ => None,
        }
    }

    /// The wheel over a slider moves it (up = more), one step a notch; a touchpad's finer
    /// deltas move it by their share. Over a list it scrolls.
    pub fn on_wheel(&mut self, g: &Gfx, pal: &Palette, delta: i16) {
        if self.drag.is_some() || self.mute_press.is_some() {
            return;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let (x, y) = self.local((pt.x - self.sx) as f32, (pt.y - self.sy) as f32);
        if self.list_wheel(g, pal, (x, y), delta as f32 / 120.0) {
            return;
        }
        let over = self.els.iter().find_map(|e| match e {
            // (Not the pictures of sliders in Edit Controls: they have no id.)
            El::Slider { r, id, v: Some(v), .. } if *id != 0 && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom => Some((*r, *id, *v)),
            _ => None,
        });
        let Some((r, id, v)) = over else { return };
        let Some(v) = slider::stepped(v, delta as f32 / 120.0) else { return };
        self.grab = 0.0;
        self.drag_to(id, knob_x(&r, v) + self.margin);
        self.relayout_values(g, pal);
    }

    pub fn on_move(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        // The button was released somewhere we didn't see (capture lost): end the drag.
        let down = unsafe { GetKeyState(VK_LBUTTON.0 as i32) } < 0;
        if !down && self.edit_up(g, pal) {
            return;
        }
        let at = self.local(x, y);
        if self.edit_move(g, pal, at.0, at.1) {
            return;
        }
        if (self.drag.is_some() || self.mute_press.is_some()) && !down {
            self.cancel_drag(g, pal);
            return;
        }
        if self.pressed.is_some() && !down {
            // Released where we didn't see it (a plain press has no capture): not held anymore.
            self.pressed = None;
            self.pressed_net = None;
            self.pressed_bt = None;
            self.pressed_out = None;
            self.render(g, pal);
        }
        if let Some(px) = self.mute_press {
            let (lx, _) = self.local(x, y);
            if (lx - px).abs() > 3.0 * self.s {
                self.mute_press = None;
                let id = self.pressed.take().unwrap_or(A_VOL);
                // Pressed on the knob (low volume): keep the grab offset so the value doesn't jump.
                let grab = match self.slider(id) {
                    Some((r, v)) if (px - knob_x(&r, v)).abs() <= (r.bottom - r.top) / 2.0 => px - knob_x(&r, v),
                    _ => 0.0,
                };
                self.start_drag(id, grab, x);
                self.relayout_values(g, pal);
            }
            return;
        }
        if let Some(id) = self.drag {
            // At most one apply per frame: a faster move waits for `DRAG_TIMER` (`on_async`).
            match self.drag_last.map(|t| t.elapsed().as_millis() as u64) {
                Some(ms) if ms < DRAG_STEP_MS && !self.offscreen => {
                    if self.drag_pending.replace(x).is_none() {
                        unsafe {
                            SetTimer(Some(self.fg), DRAG_TIMER, (DRAG_STEP_MS - ms).max(1) as u32, Some(post_async));
                        }
                    }
                }
                _ => {
                    self.drag_pending = None;
                    self.drag_last = Some(Instant::now());
                    self.drag_to(id, x);
                    self.relayout_values(g, pal);
                }
            }
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.render(g, pal);
        }
    }

    pub fn on_down(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        if self.wifi_down(g, pal, x, y) {
            return;
        }
        let h = self.hit(x, y);
        self.pressed = h;
        self.pressed_net = None;
        self.pressed_bt = None;
        self.pressed_out = None;
        let Some(id) = h else { return };
        // Remember what the row showed: the list may re-sort before the release.
        if (A_NET..A_BTDEV).contains(&id) {
            self.pressed_net = self.net_rows.get((id - A_NET) as usize).cloned();
        } else if (A_BTDEV..A_OUT).contains(&id) {
            self.pressed_bt = self.bt_row_at(id);
        } else if (A_OUT..A_OUT + 100).contains(&id) {
            self.pressed_out = self.out_rows.get((id - A_OUT) as usize).cloned();
        }
        let at = self.local(x, y);
        if self.edit_down(id, at.0, at.1) {
            return;
        }
        if id == playing::A_SCRUB {
            unsafe {
                SetCapture(self.fg);
            }
            self.start_drag(id, 0.0, x);
            self.relayout_values(g, pal);
            return;
        }
        if id != A_BRIGHT && !self.is_volume(id) {
            return;
        }
        let Some((r, v)) = self.slider(id) else { return };
        let (lx, _) = self.local(x, y);
        let hgt = r.bottom - r.top;
        let kx = knob_x(&r, v);
        unsafe {
            SetCapture(self.fg);
        }
        if self.is_volume(id) && lx < r.left + hgt {
            // The speaker glyph (checked first: at low volume the knob covers it): a click toggles
            // mute, moving > 3 px turns it into a drag (decided in on_move / on_up).
            self.mute_press = Some(lx);
            return;
        } else if (lx - kx).abs() <= hgt / 2.0 {
            // On the knob: drag from where it was grabbed (no jump).
            self.start_drag(id, lx - kx, x);
        } else {
            self.start_drag(id, 0.0, x);
        }
        self.relayout_values(g, pal);
    }

    /// Right-click (Arfa tried it): on the Control Center's grid it opens the module's detail
    /// view, like a click on its title.
    pub fn on_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        if self.kind == Some(PanelKind::Notifications) {
            self.nc_rclick(g, pal, x, y);
            return None;
        }
        // Bluetooth view: a paired device's actions.
        if self.kind == Some(PanelKind::Control) && self.view == CcView::Bluetooth && self.drag.is_none() {
            return self.bt_rclick(g, pal, x, y);
        }
        if let Some(r) = self.wifi_rclick(g, pal, x, y) {
            return r;
        }
        if self.kind != Some(PanelKind::Control) || self.view != CcView::Main || self.drag.is_some() {
            return None;
        }
        let v = match self.hit(x, y)? {
            A_WIFI | A_WIFI_MORE => CcView::Wifi,
            A_BT | A_BT_MORE => CcView::Bluetooth,
            A_HOT | A_HOT_MORE => CcView::Hotspot,
            A_FOCUS | A_FOCUS_MORE => CcView::Focus,
            A_DARK | A_BRIGHT | A_DISPLAY_MORE => CcView::Display,
            A_VOL | A_SOUND_MORE | A_OUTPUT => CcView::Sound,
            A_MIRROR => CcView::Mirror,
            A_PREV | A_PLAY | A_NEXT | playing::A_NP => CcView::Playing,
            n => self.module_view(n)?,
        };
        self.pressed = None;
        self.set_view(g, pal, v);
        None
    }

    /// Returns an action for the app (if any).
    pub fn on_up(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) -> Option<Ext> {
        if self.edit_up(g, pal) {
            return None;
        }
        if self.mute_press.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
            let id = self.pressed.take().filter(|id| *id != A_VOL).unwrap_or(A_MUTE);
            return self.click(g, pal, id, 0.0);
        }
        if let Some(id) = self.drag {
            // The value the pointer ends on (a held-back move included).
            self.drag_pending = None;
            self.drag_to(id, x);
            self.end_drag();
            self.relayout_values(g, pal);
            return None;
        }
        let p = self.pressed.take();
        let h = self.hit(x, y);
        let id = p.filter(|p| Some(*p) == h)?;
        let (lx, _) = self.local(x, y);
        self.click(g, pal, id, lx)
    }

    /// WM_CAPTURECHANGED / button released elsewhere: stop dragging, keep the value.
    pub fn cancel_drag(&mut self, g: &Gfx, pal: &Palette) {
        self.edit_up(g, pal);
        let had = self.drag.is_some() || self.mute_press.is_some();
        if self.mute_press.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.end_drag();
        self.pressed = None;
        if had && self.open {
            self.relayout_values(g, pal);
        }
    }

    pub(super) fn end_drag(&mut self) {
        let Some(id) = self.drag else { return };
        // A move still held back by the throttle is where the drag ended.
        if let Some(x) = self.drag_pending.take() {
            self.drag_to(id, x);
        }
        self.drag = None;
        self.drag_last = None;
        unsafe {
            if !self.offscreen {
                let _ = KillTimer(Some(self.fg), DRAG_TIMER);
            }
            let _ = ReleaseCapture();
        }
        self.pressed = None;
        if id == A_VOL {
            // Show the real level and mute state.
            if let Some(a) = &self.audio {
                if let Some(v) = a.read() {
                    self.vol = Some(v);
                }
            }
        } else if id == playing::A_SCRUB {
            self.np_release();
            self.np_arm();
        } else {
            self.flush_brightness();
        }
    }

    pub(super) fn drag_to(&mut self, id: u32, x: f32) {
        let (lx, _) = self.local(x, 0.0);
        if id == playing::A_SCRUB {
            self.np_hold(lx);
            return;
        }
        let Some((r, _)) = self.slider(id) else { return };
        let v = value_at(&r, lx - self.grab);
        if self.app_volume(id, v) {
            return;
        }
        if id == A_VOL {
            if let Some(a) = &self.audio {
                if a.set_volume(v) {
                    let muted = self.vol.map(|m| m.1).unwrap_or(false);
                    self.vol = Some((v, if v > 0.001 { false } else { muted }));
                }
            }
        } else {
            self.bright = Bright::Value(v);
            self.pending_bright = Some(v);
        }
    }

    /// Update slider values without rebuilding the whole panel.
    pub(super) fn relayout_values(&mut self, g: &Gfx, pal: &Palette) {
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        let bright = match self.bright {
            Bright::Value(v) => Some(v),
            _ => None,
        };
        self.np_values();
        let apps: Vec<(u32, (f32, bool))> = self.els.iter().filter_map(|e| if let El::Slider { id, .. } = e { Some((*id, self.app_level(*id)?)) } else { None }).collect();
        for e in &mut self.els {
            if let El::Slider { v, id, ch, dim, .. } = e {
                if let Some((_, (level, muted))) = apps.iter().find(|a| a.0 == *id) {
                    (*v, *dim) = (Some(*level), *muted);
                    *ch = if *muted { G_MUTE } else { G_VOL };
                    continue;
                }
                if *id == A_VOL {
                    *v = self.vol.map(|v| v.0);
                    *ch = if muted { G_MUTE } else { G_VOL };
                    *dim = muted;
                } else if *id == A_BRIGHT {
                    *v = bright;
                }
            }
        }
        self.render(g, pal);
    }

    /// Send the pending brightness (the worker applies only the newest value).
    pub fn flush_brightness(&mut self) {
        if let Some(v) = self.pending_bright.take() {
            controls::brightness_set(v);
        }
    }

    pub(super) fn click(&mut self, g: &Gfx, pal: &Palette, id: u32, lx: f32) -> Option<Ext> {
        match id {
            A_WIFI => {
                if !self.wifi.present {
                    // Nothing to switch: the view says why (no adapter, or Try Again).
                    if self.wifi_loaded {
                        self.set_view(g, pal, CcView::Wifi);
                    }
                    return None;
                }
                if self.wifi_pending.is_some() {
                    return None;
                }
                // Optimistic: flip now, confirm / revert when the worker reports back.
                let on = !self.wifi.radio_on;
                self.wifi_refused = None;
                self.wifi_pending = Some(on);
                self.wifi.radio_on = on;
                if !on {
                    self.wifi.nets.clear();
                }
                controls::radio_set(true, on);
            }
            A_BT => {
                if self.bt_pending.is_some() {
                    return None;
                }
                match self.bt {
                    None if self.bt_loaded => {
                        // No adapter: the view says so.
                        self.set_view(g, pal, CcView::Bluetooth);
                        return None;
                    }
                    None => {
                        // Still unknown (the radio query may have timed out): ask again.
                        controls::bluetooth_watch(true);
                        return None;
                    }
                    Some(cur) => {
                        self.bt_refused = None;
                        self.bt_pending = Some(!cur);
                        self.bt = Some(!cur);
                        controls::radio_set(false, !cur);
                    }
                }
            }
            A_DARK => {
                controls::set_dark_mode(!self.dark);
                // Show what Windows really has now (the write can fail).
                self.dark = shell::system_dark_mode();
            }
            A_MIRROR => {
                self.set_view(g, pal, CcView::Mirror);
                return None;
            }
            // Windows has no public call for a desktop app to start a Miracast session: a wireless
            // display (and the footer) hand over to the Cast flyout (Win+K).
            A_CAST => return Some(Ext::Keys(vec![0x5B, b'K' as u16])),
            n if (A_SINK..A_SINK + MAX_SINKS as u32).contains(&n) => return Some(Ext::Keys(vec![0x5B, b'K' as u16])),
            n if (A_DMODE..A_DMODE + Mode::ALL.len() as u32).contains(&n) => {
                let m = Mode::ALL[(n - A_DMODE) as usize];
                let d = self.disp.displays.as_ref()?;
                if d.count < 2 || self.disp.mode_pending.is_some() || d.mode == Some(m) {
                    return None;
                }
                self.disp.mode_pending = Some(m);
                self.disp.mode_failed = false;
                display::mode_set(m, self.origin());
            }
            A_HDR => {
                let h = self.disp.displays.as_ref()?.hdr.clone()?;
                if self.disp.hdr_pending.is_some() {
                    return None;
                }
                self.disp.hdr_pending = Some(!h.on);
                self.disp.hdr_failed = false;
                display::hdr_set(&h, !h.on, self.origin());
            }
            A_WIFI_MORE => {
                self.set_view(g, pal, CcView::Wifi);
                return None;
            }
            A_BT_MORE => {
                self.set_view(g, pal, CcView::Bluetooth);
                return None;
            }
            A_HOT_MORE => {
                self.set_view(g, pal, CcView::Hotspot);
                return None;
            }
            A_FOCUS_MORE => {
                self.set_view(g, pal, CcView::Focus);
                return None;
            }
            A_DISPLAY_MORE => {
                self.set_view(g, pal, CcView::Display);
                return None;
            }
            A_SOUND_MORE | A_OUTPUT => {
                self.set_view(g, pal, CcView::Sound);
                return None;
            }
            A_BACK => {
                self.set_view(g, pal, CcView::Main);
                return None;
            }
            A_HOT => {
                let h = self.hotspot.as_mut()?;
                if self.hotspot_pending.is_some() {
                    return None;
                }
                if !h.supported {
                    return Some(Ext::Uri("ms-settings:network-mobilehotspot"));
                }
                h.on = !h.on;
                h.note.clear();
                self.hotspot_pending = Some(h.on);
                devices::hotspot_set(h.on);
            }
            A_FOCUS => {
                if self.focus_pending.is_some() {
                    return None;
                }
                match self.focus {
                    // No Focus API (older Windows): the notification center has Do Not Disturb.
                    None => return self.focus_loaded.then(|| Ext::Keys(vec![0x5B, b'N' as u16])),
                    Some(on) => {
                        self.focus = Some(!on);
                        self.focus_pending = Some(!on);
                        devices::focus_set(!on, None);
                    }
                }
            }
            n if (A_FOCUS_FOR..A_FOCUS_FOR + FOCUS_MINUTES.len() as u32).contains(&n) => {
                if self.focus.is_none() || self.focus_pending.is_some() {
                    return None;
                }
                self.focus = Some(true);
                self.focus_pending = Some(true);
                devices::focus_set(true, Some(FOCUS_MINUTES[(n - A_FOCUS_FOR) as usize]));
            }
            A_NIGHT => {
                // Unknown blob format or a write that didn't stick: Windows' own page.
                let Some(n) = self.disp.night.clone() else { return Some(Ext::Uri("ms-settings:nightlight")) };
                if !display::night_set(!n.on) {
                    self.disp.night = display::night_read();
                    return Some(Ext::Uri("ms-settings:nightlight"));
                }
                self.disp.night = display::night_read();
            }
            A_NOTIF => return Some(Ext::Keys(vec![0x5B, b'N' as u16])),
            A_NOTIF_SETTINGS => return Some(Ext::Uri("ms-settings:notifications")),
            A_WIFI_REFUSED => return self.refused_open(true),
            A_BT_REFUSED => return self.refused_open(false),
            A_WIFI_LOCATION => return Some(Ext::Uri("ms-settings:privacy-location")),
            A_BT_SETTINGS => return Some(Ext::Uri("ms-settings:bluetooth")),
            A_HOT_SETTINGS => return Some(Ext::Uri("ms-settings:network-mobilehotspot")),
            A_DISPLAY_SETTINGS => return Some(Ext::Uri("ms-settings:display")),
            A_SOUND_SETTINGS => return Some(Ext::Uri("ms-settings:sound")),
            A_VOL | A_MUTE => {
                if let Some(a) = &self.audio {
                    if a.toggle_mute() {
                        self.vol = a.read();
                    }
                }
            }
            A_PREV | A_PLAY | A_NEXT => {
                let cmd = match id {
                    A_PREV => MediaCmd::Prev,
                    A_PLAY => MediaCmd::PlayPause,
                    _ => MediaCmd::Next,
                };
                if cmd == MediaCmd::PlayPause {
                    self.np_toggled();
                }
                controls::media_cmd(cmd);
            }
            A_PLAYER => return self.media.clone().map(Ext::Player),
            A_SETTINGS => return Some(Ext::Uri("ms-settings:")),
            A_WIFI_SETTINGS => return Some(Ext::Uri("ms-settings:network-wifi")),
            // "Other…": Join Other Network, in our own sheet.
            A_WIN_NETS => self.wifi_open_other(),
            A_BATT_SETTINGS => return Some(Ext::Uri("ms-settings:batterysaver")),
            A_MODE => {
                let r = self.els.iter().find_map(|e| match e {
                    El::Seg { r, .. } => Some(*r),
                    _ => None,
                })?;
                let i = (((lx - r.left) / (r.right - r.left)) * 3.0).floor().clamp(0.0, 2.0) as usize;
                self.mode = Some(Some(i));
                controls::set_power_mode(i);
            }
            A_DISCONNECT => controls::wifi_disconnect(),
            A_RETRY => self.retry(),
            A_CAL_NOTE => return Some(Ext::Workflow(crate::features::CMD_SETTINGS)),
            n if wifi::owns(n) => return self.wifi_click(g, pal, n),
            n if notifications::owns(n) => return self.nc_click(g, pal, n),
            n if modules::owns(n) => return self.modules_click(g, pal, n),
            n if sound::owns(n) => return self.sound_click(g, pal, n),
            n if playing::owns(n) => {
                self.np_click(g, pal, n);
                return None;
            }
            A_CAL_PREV => self.cal_offset -= 1,
            A_CAL_NEXT => self.cal_offset += 1,
            A_CAL_TODAY => {
                self.cal_offset = 0;
                self.cal_sel = None;
            }
            A_CAL_NOTIF => return Some(Ext::Notify(crate::ui::notify::Request::Center)),
            A_CAL_SETTINGS => return Some(Ext::Uri("ms-settings:dateandtime")),
            n if (A_CAL_EVENT..A_CAL_EVENT + 20).contains(&n) => {
                if let Some(e) = self.cal_event_click((n - A_CAL_EVENT) as usize) {
                    return Some(e);
                }
            }
            n if (A_BTDEV..A_OUT).contains(&n) => return self.bt_click(g, pal, n),
            n if n >= A_OUT => {
                let out = self.pressed_out.take()?;
                if self.out_pending.is_some() || self.outputs.iter().any(|o| o.id == out && o.default) {
                    return None;
                }
                self.out_failed = None;
                self.out_pending = Some(out.clone());
                devices::output_set(out);
            }
            n if n >= A_NET => {
                let ssid = self.pressed_net.take()?;
                // Already joining it (a double click, a held Return): a second request would
                // only start the attempt over.
                if self.connecting.as_ref().is_some_and(|c| c.0 == ssid && (c.1.elapsed().as_millis() as u32) < CONNECT_TIMEOUT_MS) {
                    // (The row's pressed look goes.)
                    self.render(g, pal);
                    return None;
                }
                let net = self.wifi.nets.iter().find(|x| x.ssid == ssid).cloned()?;
                // New secured networks: our password / enterprise sheet.
                if let Some(r) = self.wifi_join_net(g, pal, &net) {
                    return r;
                }
                if !controls::wifi_connect(&net) {
                    // Secured network without a saved profile: Windows asks for the password.
                    return Some(Ext::Uri("ms-availablenetworks:"));
                }
                self.connecting = Some((net.ssid, Instant::now()));
                self.connect_failed = None;
                self.want_refresh = Some(CONNECT_TIMEOUT_MS);
                // The row's spinner turns (its timer is armed by the relayout below).
                self.wifi_spin();
            }
            _ => return None,
        }
        self.relayout(g, pal);
        None
    }
}

/// Knob center of a module slider (`widgets::slider`, the knob inset by half the height).
fn knob_x(r: &D2D_RECT_F, v: f32) -> f32 {
    slider::knob_x(r, slider::module_inset(r), v)
}

/// Inverse of [`knob_x`].
fn value_at(r: &D2D_RECT_F, x: f32) -> f32 {
    slider::value_at(r, slider::module_inset(r), x)
}
