//! Alt + drag on the menu bar (macOS: Command + drag): the status items and the tray icons take
//! the order the user gives them, on every display's bar. The order of the status items is
//! `extras_order`, that of the tray icons the order of their `tray_pin` lines. The mouse is
//! captured only while the button is down. The rules are in `ui/barorder.rs`.

use super::*;
use crate::ui::barorder::{self, Item, Key, Order};

pub(super) struct BarDrag {
    key: Key,
    /// From the item's left edge to the pointer.
    grab: f32,
    /// The bar it is on.
    bar: usize,
    /// As it was, for a drag that is taken away.
    order: Order,
    pins: Vec<String>,
}

impl App {
    /// A press on `seg` at `x`: with Alt held the item comes along. false = not that.
    /// (Inside `with_bar`, as all of this.)
    pub(super) fn begin_bar_drag(&mut self, seg: Option<Seg>, x: f32) -> bool {
        if unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } >= 0 {
            return false;
        }
        let Some((seg, b)) = seg.zip(self.bar.as_ref()) else { return false };
        let key = match seg {
            Seg::Tray(_) => b.tray_id(seg).map(Key::Tray),
            _ => Item::of(seg).map(Key::Item),
        };
        let Some((key, at)) = key.and_then(|k| Some((k, b.slide.laid(k)?))) else { return false };
        let order = b.order;
        self.close_menu(false);
        self.close_panel(false);
        self.tip_clicked();
        self.bar_drag = Some(BarDrag { key, grab: x - at, bar: self.bar_at.unwrap_or(0), order, pins: self.cfg.tray_pins.clone() });
        if let Some(b) = &mut self.bar {
            b.pressed = None;
            b.slide.drag = Some((key, at));
            unsafe {
                SetCapture(b.fg);
            }
        }
        true
    }

    pub(super) fn drag_bar_item(&mut self, x: f32) {
        let Some((key, grab)) = self.bar_drag.as_ref().map(|d| (d.key, d.grab)) else { return };
        let Some(b) = &mut self.bar else { return };
        // It stays among its own kind.
        let group = b.movable(key);
        let Some(w) = group.iter().find(|g| g.0 == key).map(|g| g.2 - g.1) else { return };
        let (lo, hi) = group.iter().fold((f32::MAX, f32::MIN), |(l, h), g| (l.min(g.1), h.max(g.2)));
        let left = (x - grab).clamp(lo, (hi - w).max(lo));
        let middle = left + w / 2.0;
        b.slide.drag = Some((key, left));
        match key {
            Key::Item(item) => {
                let mids: Vec<(Item, f32)> = group.iter().filter_map(|g| if let Key::Item(i) = g.0 { Some((i, (g.1 + g.2) / 2.0)) } else { None }).collect();
                let new = barorder::moved(&b.order, item, middle, &mids);
                if new != b.order {
                    b.slide.arm();
                    b.order.copy_from_slice(&new);
                }
            }
            Key::Tray(id) => {
                let mids: Vec<(u64, f32)> = group.iter().filter_map(|g| if let Key::Tray(i) = g.0 { Some((i, (g.1 + g.2) / 2.0)) } else { None }).collect();
                let ids: Vec<u64> = b.tray.iter().map(|t| t.id).collect();
                let new = barorder::moved(&ids, id, middle, &mids);
                if new != ids {
                    b.slide.arm();
                    let (mut shown, _) = self.tray_split();
                    shown.sort_by_key(|ic| new.iter().position(|i| *i == ic.id).unwrap_or(usize::MAX));
                    let keys: Vec<String> = shown.into_iter().map(|ic| ic.pin_key).collect();
                    self.cfg.tray_pins = barorder::pins(&self.cfg.tray_pins, &keys);
                    self.refresh_tray();
                }
            }
        }
        self.render_bar();
    }

    /// The button is up (`keep`), or the mouse was taken away (the old order comes back).
    pub(super) fn end_bar_drag(&mut self, keep: bool) {
        let Some(d) = self.bar_drag.take() else { return };
        let Some(b) = &mut self.bar else { return };
        unsafe {
            if GetCapture() == b.fg {
                let _ = ReleaseCapture();
            }
        }
        // (The capture ended the leave tracking.)
        b.tracking = true;
        Self::track_leave(b.fg);
        if !keep && b.order != d.order {
            b.slide.arm();
            b.order = d.order;
        }
        b.slide.drop_item();
        let order = b.order;
        if !keep && self.cfg.tray_pins != d.pins {
            self.cfg.tray_pins.clone_from(&d.pins);
            self.refresh_tray();
        }
        if order != d.order {
            self.cfg.extras_order = barorder::names(&order, &self.cfg.extras_order);
        }
        if order != d.order || self.cfg.tray_pins != d.pins {
            self.save_cfg();
        }
        self.render_bar();
        self.start_anim();
    }

    /// Something ends the drag from outside: another window took the mouse, a game, a new layout.
    pub(super) fn cancel_bar_drag(&mut self) {
        if let Some(k) = self.bar_drag.as_ref().map(|d| d.bar) {
            self.with_bar(k, |a| a.end_bar_drag(false));
        }
    }
}
