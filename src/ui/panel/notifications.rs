//! The Notification Center panel: today's notifications grouped by app (newest first), the
//! upcoming dates from the vault on top. It slides in from the screen's right edge under the
//! menu bar (`anim.rs`, `slide_dx`); Reduce Motion: a fade.

use super::*;
use crate::ui::notify::{Group, Request};

/// Element ids 2000..2600 belong to this module.
const A_NC_CLEAR_ALL: u32 = 2000;
const A_NC_WINDOWS: u32 = 2001;
/// + group index (`nc_keys`).
const A_NC_GROUP: u32 = 2100;
/// + row index (`nc_rows`).
const A_NC_NOTE: u32 = 2200;
/// + row index: the card's close button (on hover).
const A_NC_DISMISS: u32 = 2400;
const A_NC_END: u32 = 2600;
/// The card's close button: radius and its centre's inset from the card's top-left corner
/// (on the corner's curve, as on a banner).
const DISMISS_R: f32 = 9.0;
const DISMISS_AT: f32 = 6.0;
/// A cleared group's close button.
const G_CLOSE: char = '\u{E711}';

/// Width (DIP): a banner's width (344) less the panel's own inset.
const NC_W: f32 = 340.0;
/// A notification card: icon, the title line and up to two body lines.
const ICON: f32 = 32.0;

pub(super) fn owns(id: u32) -> bool {
    (A_NC_CLEAR_ALL..A_NC_END).contains(&id)
}

/// The icon font size for a notification icon `r` (a glyph tile's glyph).
pub(super) fn icon_glyph_size(r: &D2D_RECT_F) -> f32 {
    ((r.bottom - r.top) * 0.55).max(1.0)
}

impl Panel {
    /// The groups the Notification Center lists (the app sets them before it opens and after
    /// anything in the list changed; then `refresh_layout`).
    pub fn set_notifications(&mut self, groups: Vec<Group>) {
        self.nc = groups;
    }

    pub(super) fn build_notifications(&mut self, g: &Gfx) -> (f32, f32) {
        self.ensure_fonts(g);
        let s = self.s;
        let w = NC_W;
        let (p, wr) = (8.0 * s, w * s - 8.0 * s);
        let inner = 12.0 * s;
        self.nc_rows.clear();
        self.nc_keys.clear();
        // Room below the bar: everything that does not fit is left out (the newest stay).
        let max_h = ((self.mon.bottom - self.top) as f32 - 24.0 * s).max(200.0 * s);

        // ---- header: "Notifications"           [Clear All]
        let mut y = 10.0 * s;
        let hh = 26.0 * s;
        self.text(rf(p + 6.0 * s, y, wr - 90.0 * s, y + hh), "Notifications", Font::Title, false, Align::Left);
        if !self.nc.is_empty() {
            let bw = 74.0 * s;
            let r = rf(wr - bw, y + 2.0 * s, wr, y + hh - 2.0 * s);
            self.els.push(El::Button { r, t: "Clear All".into(), style: Btn::Plain, id: A_NC_CLEAR_ALL });
        }
        y += hh + 8.0 * s;

        // ---- upcoming dates (vault), as a card
        let events: Vec<crate::features::CalEvent> = self.cal_events.iter().take(3).cloned().collect();
        if !events.is_empty() {
            let top = y;
            let ch = (28.0 + 38.0 * events.len() as f32 + 6.0) * s;
            self.els.push(El::Card(rf(p, top, wr, top + ch)));
            self.text(rf(p + inner, top + 9.0 * s, wr - inner, top + 25.0 * s), "Upcoming", Font::SmallBold, true, Align::Left);
            let mut yy = top + 28.0 * s;
            for (i, e) in events.iter().enumerate() {
                yy = self.upcoming_row(rf(p + 4.0 * s, yy, wr - 4.0 * s, yy), p + inner, wr - inner, e, A_CAL_EVENT + i as u32);
            }
            y = top + ch + 12.0 * s;
        }

        // ---- the notifications, one group per app
        let groups = std::mem::take(&mut self.nc);
        if groups.is_empty() {
            let eh = 64.0 * s;
            self.text(rf(p, y, wr, y + eh), "No Notifications", Font::Body, true, Align::Center);
            y += eh;
        }
        let mut cut = false;
        for grp in groups.iter() {
            if cut || y + 26.0 * s + 64.0 * s > max_h {
                break;
            }
            // Group header: app name, and the button that clears this app's notifications.
            let gh = 24.0 * s;
            self.els.push(El::Icon { r: rf(p + 6.0 * s, y + 4.0 * s, p + 22.0 * s, y + 20.0 * s), icon: grp.icon.clone() });
            self.text(rf(p + 28.0 * s, y, wr - 34.0 * s, y + gh), grp.app.clone(), Font::SmallBold, true, Align::Left);
            let d = 20.0 * s;
            let cy = y + (gh - d) / 2.0;
            let id = A_NC_GROUP + self.nc_keys.len() as u32;
            if id < A_NC_NOTE {
                self.nc_keys.push(grp.key.clone());
                self.els.push(El::Circle { r: rf(wr - d - 4.0 * s, cy, wr - 4.0 * s, cy + d), ch: G_CLOSE, on: false, flat: false, wifi: None, id, pending: false });
            }
            y += gh + 4.0 * s;
            for n in &grp.notes {
                let ic = ICON * s;
                let (l, rr_) = (p + inner + ic + 10.0 * s, wr - inner);
                // The body: one or two lines as it really wraps (the rest ends in "…").
                let bh = if n.body.trim().is_empty() { 0.0 } else { self.body_height(g, n.body.trim(), rr_ - l) };
                let th = 17.0 * s;
                let ch = (th + bh + 22.0 * s).max(56.0 * s).round();
                if y + ch > max_h {
                    cut = true;
                    break;
                }
                let k = self.nc_rows.len() as u32;
                let id = A_NC_NOTE + k;
                let r = rf(p, y, wr, y + ch);
                self.els.push(El::Card(r));
                let close = id < A_NC_DISMISS;
                if close {
                    self.nc_rows.push(n.id);
                    self.els.push(El::Row { r, id });
                }
                let iy = y + (ch - ic) / 2.0;
                self.els.push(El::Icon { r: rf(p + inner, iy, p + inner + ic, iy + ic), icon: n.icon.clone() });
                let ty = y + (ch - th - bh) / 2.0;
                self.text(rf(rr_ - 64.0 * s, ty + 1.0 * s, rr_, ty + th), n.when.clone(), Font::Tiny, true, Align::Right);
                let title = if n.title.trim().is_empty() { grp.app.clone() } else { n.title.clone() };
                self.text(rf(l, ty, rr_ - 68.0 * s, ty + th), title, Font::BodyBold, false, Align::Left);
                if bh > 0.0 {
                    self.els.push(El::Text { r: rf(l, ty + th, rr_, ty + th + bh), t: n.body.trim().to_string(), f: Font::Small, dim: false, a: Align::Left, lay: None, wrap: true });
                }
                // Last, so it takes the pointer before the card under it.
                if close {
                    let (cx, cy, d) = (p + DISMISS_AT * s, y + DISMISS_AT * s, DISMISS_R * s);
                    self.els.push(El::Dismiss { r: rf(cx - d, cy - d, cx + d, cy + d), row: id, id: A_NC_DISMISS + k });
                }
                y += ch + 6.0 * s;
            }
            if grp.more > 0 && !cut {
                self.text(rf(p + 6.0 * s, y - 2.0 * s, wr, y + 14.0 * s), format!("{} more", grp.more), Font::Tiny, true, Align::Left);
                y += 16.0 * s;
            }
            y += 6.0 * s;
        }
        self.nc = groups;

        // ---- companion mode: Windows keeps its own toasts
        if self.nc_windows_link {
            self.els.push(El::Sep(p + 6.0 * s, wr - 6.0 * s, y));
            y += 6.0 * s;
            y = self.row(y, w, G_BELL, "Windows Notifications…", A_NC_WINDOWS);
            y += 2.0 * s;
        }
        (w, y + 6.0 * s)
    }

    /// Height of a card's body text `w` px wide: its real lines, at most two.
    fn body_height(&self, g: &Gfx, t: &str, w: f32) -> f32 {
        let fallback = 16.0 * self.s;
        let Some(fmt) = self.font(Font::Small, Align::Left) else { return fallback };
        let w16: Vec<u16> = t.encode_utf16().collect();
        let Ok(lay) = (unsafe { g.dw.CreateTextLayout(&w16, fmt, w.max(1.0), 1e5) }) else { return fallback };
        unsafe {
            let _ = lay.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP);
        }
        let mut m = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
        if unsafe { lay.GetMetrics(&mut m) }.is_err() || m.lineCount == 0 {
            return fallback;
        }
        (m.height / m.lineCount as f32 * m.lineCount.min(2) as f32).ceil()
    }

    /// A click on one of this module's elements.
    pub(super) fn nc_click(&mut self, id: u32) -> Option<Ext> {
        match id {
            A_NC_CLEAR_ALL => Some(Ext::Notify(Request::ClearAll)),
            A_NC_WINDOWS => Some(Ext::Notify(Request::Windows)),
            n if (A_NC_GROUP..A_NC_NOTE).contains(&n) => self.nc_keys.get((n - A_NC_GROUP) as usize).map(|k| Ext::Notify(Request::ClearGroup(k.clone()))),
            n if (A_NC_NOTE..A_NC_DISMISS).contains(&n) => self.nc_rows.get((n - A_NC_NOTE) as usize).map(|id| Ext::Notify(Request::Open(*id))),
            n if (A_NC_DISMISS..A_NC_END).contains(&n) => self.nc_rows.get((n - A_NC_DISMISS) as usize).map(|id| Ext::Notify(Request::Dismiss(*id))),
            _ => None,
        }
    }
}

/// `--notify-render`: the Notification Center with these groups and dates, as a PNG (no window).
/// `hover`: the pointer on the first card (its close button shows).
#[cfg(aroot_dev)]
#[allow(clippy::too_many_arguments)]
pub fn render_nc_shot(g: &Gfx, pal: &Palette, groups: Vec<Group>, events: Vec<crate::features::CalEvent>, windows_link: bool, hover: bool, s: f32, path: &std::path::Path) -> String {
    let mut p = match Panel::offscreen(g, pal.dark) {
        Ok(p) => p,
        Err(e) => return format!("failed {}: {e}", path.display()),
    };
    p.kind = Some(PanelKind::Notifications);
    p.mon = RECT { left: 0, top: 0, right: 4000, bottom: 3000 };
    p.set_scale(s);
    p.anchor = (3000, 3000);
    p.top = 40;
    p.cal_events = events;
    p.nc = groups;
    p.nc_windows_link = windows_link;
    p.shot_bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
    set_sim_backdrop(p.shot_bg);
    p.relayout(g, pal);
    if hover && !p.nc_rows.is_empty() {
        p.hover = Some(A_NC_NOTE);
        p.render(g, pal);
    }
    let r = match p.surf.save_png(path) {
        Ok(()) => format!("wrote {} ({}x{} px)", path.display(), p.surf.w, p.surf.h),
        Err(e) => format!("failed {}: {e}", path.display()),
    };
    set_sim_backdrop(None);
    r
}
