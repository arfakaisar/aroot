//! Control Center › Now Playing: the module in the grid, and its view with the artwork, the
//! position in the track and the players to choose from (`system::media`).
//!
//! The position goes on by itself from what the player last said, so the view asks for nothing
//! while it is open: a one-shot timer a second moves the scrubber, only while something plays
//! and only in this view.

use super::*;
use crate::system::media::{self, MediaSource, SEEK_MS};

/// Element ids 3000..3100 belong to this file.
pub(super) const A_NP: u32 = 3000;
pub(super) const A_SCRUB: u32 = 3001;
/// + slot (`Np::slots`): a player under "Playing From".
const A_NP_SRC: u32 = 3010;
const A_END: u32 = 3100;

/// Timer on the panel's window: the next second of the scrubber.
pub(super) const PLAY_TIMER: usize = 440;

/// Seconds an arrow key moves the position.
const KEY_STEP: f64 = 5.0;
/// Most players listed.
const MAX_SOURCES: usize = 6;

pub(super) fn owns(id: u32) -> bool {
    (A_NP..A_END).contains(&id)
}

/// State of the Now Playing view.
#[derive(Default)]
pub(super) struct Np {
    /// The view is open: position and players are followed.
    watching: bool,
    /// Under the pointer: where the scrubber is held (s).
    pub held: Option<f64>,
    /// Asked for and not reported by the player yet: (when, where in s, the track).
    sought: Option<(Instant, f64, String)>,
    /// When the shown second changes next.
    due: Option<Instant>,
    /// Which player an id stands for, for as long as the view is open (the list may re-sort
    /// between press and release).
    slots: Vec<usize>,
    /// Colour of the artwork (its pixels' address, colour).
    tint: Option<(usize, (f32, f32, f32))>,
}

/// Seconds as a player shows them: 3:07, 1:02:09.
pub(super) fn clock(t: f64) -> String {
    let t = t.max(0.0) as u64;
    let (h, m, s) = (t / 3600, t / 60 % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The colour an artwork (premultiplied BGRA) lends the panel: the average, where strong colours
/// count more, made a little stronger. A grey cover stays grey.
fn tint_of(px: &[u8]) -> (f32, f32, f32) {
    let (mut sum, mut weight) = ([0.0f32; 3], 0.0f32);
    // (A few thousand pixels say as much as all of them.)
    let step = (px.len() / 4 / 4096).max(1) * 4;
    for p in px.as_chunks::<4>().0.iter().step_by(step / 4) {
        let c = [p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0];
        let (lo, hi) = (c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        let w = 0.02 + (hi - lo) * hi;
        for k in 0..3 {
            sum[k] += c[k] * w;
        }
        weight += w;
    }
    if weight <= 0.0 {
        return (0.5, 0.5, 0.5);
    }
    let c = sum.map(|v| v / weight);
    let grey = (c[0] + c[1] + c[2]) / 3.0;
    let [r, g, b] = c.map(|v| (grey + (v - grey) * 1.35).clamp(0.0, 1.0));
    (r, g, b)
}

impl Panel {
    /// The buttons: (symbol, id, whether the player takes it now). Nothing playing, or no such
    /// command now (a radio stream: no next): dimmed and without effect (HIG: disabled controls
    /// look disabled instead of silently failing).
    fn np_buttons(&self) -> [(char, u32, bool); 3] {
        let playing = self.media.as_ref().is_some_and(|m| m.playing);
        let can = self.media.as_ref().map(|m| m.can);
        [(G_PREV, A_PREV, can.is_some_and(|c| c.prev)), (if playing { G_PAUSE } else { G_PLAY }, A_PLAY, can.is_some_and(|c| c.play)), (G_NEXT, A_NEXT, can.is_some_and(|c| c.next))]
    }

    fn np_button(&mut self, (ch, id, live): (char, u32, bool), x: f32, cy: f32, d: f32) {
        self.els.push(El::Circle { r: rf(x, cy - d / 2.0, x + d, cy + d / 2.0), ch, on: false, flat: true, wifi: None, id: if live { id } else { 0 }, pending: !live });
    }

    /// Title and the line under it.
    fn np_words(m: &MediaInfo) -> (String, String) {
        let title = if m.title.is_empty() { m.app.clone() } else { m.title.clone() };
        let sub = match (m.artist.is_empty(), m.app.is_empty()) {
            (false, false) => format!("{} · {}", m.artist, m.app),
            (false, true) => m.artist.clone(),
            (true, _) => m.app.clone(),
        };
        (title, sub)
    }

    /// The module over the whole width: artwork, title, buttons.
    pub(super) fn cc_media(&mut self, r: D2D_RECT_F) {
        let s = self.s;
        let d = 30.0 * s;
        self.els.push(El::Card(r));
        let tx = r.left + 64.0 * s;
        let tr = r.right - 10.0 * s - 3.0 * (d + 2.0 * s) - 6.0 * s;
        // The artwork and the title are one button: the Now Playing view.
        self.els.push(El::Row { r: rf(r.left + 5.0 * s, r.top + 5.0 * s, tr + 2.0 * s, r.bottom - 5.0 * s), id: A_NP });
        self.els.push(El::Art(rf(r.left + 10.0 * s, r.top + 10.0 * s, r.left + 54.0 * s, r.top + 54.0 * s)));
        match self.media.as_ref().map(Self::np_words) {
            Some((title, sub)) => {
                self.text(rf(tx, r.top + 13.0 * s, tr, r.top + 31.0 * s), title, Font::BodyBold, false, Align::Left);
                self.text(rf(tx, r.top + 31.0 * s, tr, r.top + 48.0 * s), sub, Font::Small, true, Align::Left);
            }
            None if self.media_loaded => self.text(rf(tx, r.top, tr, r.bottom), "Not Playing", Font::BodyBold, true, Align::Left),
            None => {}
        }
        for (k, b) in self.np_buttons().into_iter().enumerate() {
            self.np_button(b, r.right - 8.0 * s - (3 - k) as f32 * (d + 2.0 * s), (r.top + r.bottom) / 2.0, d);
        }
    }

    /// The module as a square (2×2).
    pub(super) fn cc_media_large(&mut self, r: D2D_RECT_F) {
        let s = self.s;
        self.els.push(El::Card(r));
        let (l, t, w) = (r.left + 11.0 * s, r.top + 11.0 * s, r.right - r.left);
        self.els.push(El::Row { r: rf(r.left + 4.0 * s, r.top + 4.0 * s, r.right - 4.0 * s, r.bottom - 42.0 * s), id: A_NP });
        self.els.push(El::Art(rf(l, t, l + 48.0 * s, t + 48.0 * s)));
        let (y, tr) = (t + 52.0 * s, r.right - 8.0 * s);
        match self.media.as_ref().map(Self::np_words) {
            Some((title, sub)) => {
                self.text(rf(l, y, tr, y + 17.0 * s), title, Font::SmallBold, false, Align::Left);
                self.text(rf(l, y + 15.0 * s, tr, y + 31.0 * s), sub, Font::Tiny, true, Align::Left);
            }
            None if self.media_loaded => self.text(rf(l, y, tr, y + 17.0 * s), "Not Playing", Font::SmallBold, true, Align::Left),
            None => {}
        }
        let d = 32.0 * s;
        let x0 = r.left + (w - 3.0 * d - 2.0 * 8.0 * s) / 2.0;
        for (k, b) in self.np_buttons().into_iter().enumerate() {
            self.np_button(b, x0 + k as f32 * (d + 8.0 * s), r.bottom - 22.0 * s, d);
        }
    }

    // ------------------------------------------------------------ the view

    pub(super) fn cc_playing(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mid = CC_W * s / 2.0;
        let media = self.media.clone();
        let sources = media.as_ref().map(|m| m.sources.clone()).filter(|v| v.len() > 1).unwrap_or_default();
        // More players to choose from: a smaller artwork, so the panel stays on the display.
        let side = if sources.len() > 2 { 160.0 } else { 200.0 } * s;
        if let Some(c) = self.np_tint() {
            self.els.push(El::Tint { r: rf(0.0, 0.0, CC_W * s, 96.0 * s + side), c });
        }
        let mut y = self.cc_header("Now Playing", None) + 8.0 * s;
        self.els.push(El::Art(rf(mid - side / 2.0, y, mid + side / 2.0, y + side)));
        y += side + 12.0 * s;
        match &media {
            Some(m) => {
                let title = if m.title.is_empty() { m.app.clone() } else { m.title.clone() };
                self.text(rf(p, y, wr, y + 21.0 * s), title, Font::Title, false, Align::Center);
                y += 21.0 * s;
                let sub = if m.artist.is_empty() && !m.title.is_empty() { m.app.clone() } else { m.artist.clone() };
                if !sub.is_empty() {
                    self.text(rf(p, y, wr, y + 19.0 * s), sub, Font::Body, true, Align::Center);
                    y += 19.0 * s;
                }
            }
            None => {
                let t = if self.media_loaded { "Not Playing" } else { "" };
                self.text(rf(p, y, wr, y + 21.0 * s), t, Font::Title, true, Align::Center);
                y += 21.0 * s;
            }
        }
        y += 6.0 * s;
        // Only with a position that makes sense (a live stream has none).
        if let Some((len, pos)) = self.np_position() {
            let seek = media.as_ref().and_then(|m| m.timeline).is_some_and(|t| t.seek);
            self.els.push(El::Scrub { r: rf(p + 4.0 * s, y, wr - 4.0 * s, y + 34.0 * s), len, pos, id: if seek { A_SCRUB } else { 0 } });
            y += 34.0 * s;
        }
        let (small, big, gap) = (38.0 * s, 48.0 * s, 16.0 * s);
        let cy = y + big / 2.0;
        let [prev, play, next] = self.np_buttons();
        self.np_button(prev, mid - big / 2.0 - gap - small, cy, small);
        self.np_button(play, mid - big / 2.0, cy, big);
        self.np_button(next, mid + big / 2.0 + gap, cy, small);
        y += big + 6.0 * s;
        if !sources.is_empty() {
            y += 2.0 * s;
            self.els.push(El::Sep(p, wr, y));
            y = self.cc_label(y + 7.0 * s, "Playing From");
            for src in sources.iter().take(MAX_SOURCES) {
                y = self.np_source(y, src);
            }
        }
        match media.filter(|m| !m.app_id.is_empty() && !m.app.is_empty()) {
            Some(m) => self.cc_footer(y, G_OPEN, &format!("Open {}", m.app), A_PLAYER),
            None => (CC_W, y + 6.0 * s),
        }
    }

    /// A player to choose. The one shown is marked by its accent circle (macOS marks a choice in
    /// a status menu so; no tick).
    fn np_source(&mut self, y: f32, src: &MediaSource) -> f32 {
        let slot = self.np.slots.iter().position(|k| *k == src.id).unwrap_or_else(|| {
            self.np.slots.push(src.id);
            self.np.slots.len() - 1
        });
        // (Dozens of players came and went while the view is open: the last ids are shared.)
        let id = A_NP_SRC + (slot as u32).min(A_END - A_NP_SRC - 1);
        let sub = match (src.title.is_empty(), src.playing) {
            (false, true) => src.title.clone(),
            (false, false) => format!("Paused · {}", src.title),
            (true, true) => "Playing".into(),
            (true, false) => "Paused".into(),
        };
        self.cc_row(y, id, G_MUSIC, src.shown, false, &src.app, Some(&sub), None)
    }

    /// Length of the track and where it is (under the pointer: where it is held).
    fn np_position(&self) -> Option<(f64, f64)> {
        let m = self.media.as_ref()?;
        let t = m.timeline?;
        Some((t.len, self.np.held.unwrap_or_else(|| t.now(m.playing)).min(t.len)))
    }

    fn np_tint(&mut self) -> Option<(f32, f32, f32)> {
        let art = self.media.as_ref()?.art.as_ref()?;
        let key = std::sync::Arc::as_ptr(&art.px) as usize;
        if self.np.tint.map(|t| t.0) != Some(key) {
            self.np.tint = Some((key, tint_of(&art.px)));
        }
        self.np.tint.map(|t| t.1)
    }

    /// The view opened or closed.
    pub(super) fn np_watch(&mut self, on: bool) {
        if std::mem::replace(&mut self.np.watching, on) == on {
            return;
        }
        // (The colour too: a later artwork may get the address of one that is gone.)
        self.np = Np { watching: on, ..Default::default() };
        if !self.offscreen {
            if !on {
                unsafe {
                    let _ = KillTimer(Some(self.fg), PLAY_TIMER);
                }
            }
            media::media_detail(on);
        }
    }

    /// News from the player.
    pub(super) fn media_news(&mut self, mut m: Option<MediaInfo>) {
        // It still reports the old position after a jump.
        if let (Some(new), Some((at, pos, title))) = (&mut m, &self.np.sought) {
            let age = at.elapsed();
            if age.as_millis() < SEEK_MS as u128 && new.title == *title {
                let on = if new.playing { age.as_secs_f64() } else { 0.0 };
                if let Some(t) = &mut new.timeline {
                    t.put(pos + on);
                }
            } else {
                self.np.sought = None;
            }
        }
        // Another track, or no position any more: what is held on to is gone.
        let same = matches!((&m, &self.media), (Some(a), Some(b)) if a.title == b.title && a.timeline.is_some());
        if !same && self.drag == Some(A_SCRUB) {
            self.np.held = None;
            self.end_drag();
        }
        if m.as_ref().is_none_or(|m| m.art.is_none()) {
            self.np.tint = None;
        }
        self.media = m;
        self.media_loaded = true;
    }

    /// Play / pause was pressed: the button and the scrubber follow at once, the player's own
    /// report corrects them.
    pub(super) fn np_toggled(&mut self) {
        if let Some(m) = &mut self.media {
            if let Some(t) = &mut m.timeline {
                t.rest(m.playing);
            }
            m.playing = !m.playing;
        }
    }

    /// Hold the scrubber at `x` (panel px).
    pub(super) fn np_hold(&mut self, x: f32) {
        let at = self.els.iter().find_map(|e| match e {
            El::Scrub { r, len, id: A_SCRUB, .. } => Some((*r, *len)),
            _ => None,
        });
        if let Some((r, len)) = at {
            self.np.held = Some(((x - r.left) / (r.right - r.left)).clamp(0.0, 1.0) as f64 * len);
        }
    }

    /// Let go of the scrubber: the track goes on from there.
    pub(super) fn np_release(&mut self) {
        if let Some(pos) = self.np.held.take() {
            self.np_seek(pos);
        }
    }

    fn np_seek(&mut self, pos: f64) {
        let Some(m) = &mut self.media else { return };
        let Some(t) = &mut m.timeline else { return };
        t.put(pos);
        self.np.sought = Some((Instant::now(), pos, m.title.clone()));
        if !self.offscreen {
            media::media_seek(t, pos);
        }
    }

    /// ←/→ on the scrubber. true = handled.
    pub(super) fn np_key(&mut self, g: &Gfx, pal: &Palette, back: bool) -> bool {
        if self.kbd_focus != Some(A_SCRUB) {
            return false;
        }
        if let Some((len, pos)) = self.np_position() {
            self.np_seek((pos + if back { -KEY_STEP } else { KEY_STEP }).clamp(0.0, len));
            self.np_values();
            self.render(g, pal);
            self.np_arm();
        }
        true
    }

    /// The scrubber's position now, without a new layout.
    pub(super) fn np_values(&mut self) {
        let Some((_, now)) = self.np_position() else { return };
        for e in &mut self.els {
            if let El::Scrub { pos, .. } = e {
                *pos = now;
            }
        }
    }

    /// Wake up when the shown second changes (only this view, only while it plays).
    pub(super) fn np_arm(&mut self) {
        self.np.due = None;
        if self.offscreen || !self.open || self.kind != Some(PanelKind::Control) || self.view != CcView::Playing || self.drag.is_some() {
            return;
        }
        let Some(m) = self.media.as_ref().filter(|m| m.playing) else { return };
        let Some(t) = &m.timeline else { return };
        if t.now(true) >= t.len {
            // At its end: the next track, or the pause, is told.
            return;
        }
        let ms = t.next_second(true);
        self.np.due = Some(Instant::now() + std::time::Duration::from_millis(ms as u64));
        unsafe {
            SetTimer(Some(self.fg), PLAY_TIMER, ms, Some(post_async));
        }
    }

    /// `PLAY_TIMER` came back (through `on_async`). true = draw again.
    pub(super) fn np_tick(&mut self) -> bool {
        // (Timers may come a little early.)
        if self.np.due.is_none_or(|d| d.saturating_duration_since(Instant::now()).as_millis() > 16) {
            return false;
        }
        self.np_values();
        self.np_arm();
        true
    }

    pub(super) fn np_click(&mut self, g: &Gfx, pal: &Palette, id: u32) {
        if id == A_NP {
            self.set_view(g, pal, CcView::Playing);
        } else if let Some(key) = id.checked_sub(A_NP_SRC).and_then(|k| self.np.slots.get(k as usize)).copied() {
            if let Some(m) = &mut self.media {
                for x in &mut m.sources {
                    x.shown = x.id == key;
                }
            }
            if !self.offscreen {
                media::media_pick(key);
            }
            self.relayout(g, pal);
        }
    }

    // ------------------------------------------------------------ drawing

    /// The position in the track: a thin capsule that grows under the pointer, with the time gone
    /// and the time left under it. `k` = hovered or held (0..1).
    pub(super) unsafe fn draw_scrub(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, pal: &Palette, r: &D2D_RECT_F, (len, pos): (f64, f64), k: f32) {
        let s = self.s;
        let cy = r.top + 8.0 * s;
        let h = (4.0 + 4.0 * k.clamp(0.0, 1.0)) * s;
        let (top, bottom) = (cy - h / 2.0, cy + h / 2.0);
        let x = r.left + (r.right - r.left) * (pos / len.max(0.001)).clamp(0.0, 1.0) as f32;
        brush.SetColor(&pal.track);
        rt.FillRoundedRectangle(&rr(r.left, top, r.right, bottom, h / 2.0), brush);
        if pal.hc {
            // (The track has the panel's own colour there.)
            brush.SetColor(&pal.text);
            rt.DrawRoundedRectangle(&rr(r.left, top, r.right, bottom, h / 2.0), brush, 1.0, None);
        }
        // (Clipped, so a short stretch keeps the track's round start.)
        brush.SetColor(&if pal.hc { pal.accent } else { with_a(pal.text, 0.72 + 0.20 * k.clamp(0.0, 1.0)) });
        rt.PushAxisAlignedClip(&rf(r.left, top - 1.0, x, bottom + 1.0), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.FillRoundedRectangle(&rr(r.left, top, r.right, bottom, h / 2.0), brush);
        rt.PopAxisAlignedClip();
        brush.SetColor(&pal.text2);
        let tr = rf(r.left, r.top + 16.0 * s, r.right, r.bottom);
        // (Both round the same way, so they change in the same moment.)
        let left = (len - pos.floor()).max(0.0);
        for (t, a) in [(clock(pos), Align::Left), (format!("−{}", clock(left)), Align::Right)] {
            if let Some(f) = self.font(Font::Tiny, a) {
                draw_str(rt, &t, f, &tr, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP);
            }
        }
    }

    /// The artwork's colour as a soft light from the top of the panel. Not on plain surfaces
    /// (contrast themes, transparency off).
    pub(super) unsafe fn draw_tint(&self, g: &Gfx, rt: &ID2D1RenderTarget, pal: &Palette, r: &D2D_RECT_F, (cr, cg, cb): (f32, f32, f32)) {
        if pal.hc || pal.opaque.is_some() {
            return;
        }
        let a = if pal.dark { 0.34 } else { 0.30 };
        // (Inside the rim, so the edge keeps its light.)
        let i = 1.5 * self.s;
        let area = rf(r.left + i, r.top + i, r.right - i, r.bottom);
        let Some(shape) = g.glass_shape(area, panel_radius(self.kind) * self.s - i) else { return };
        if let Some(b) = linear(rt, pt(0.0, area.top), pt(0.0, area.bottom), &[(0.0, col(cr, cg, cb, a)), (0.55, col(cr, cg, cb, a * 0.5)), (1.0, col(cr, cg, cb, 0.0))]) {
            rt.FillGeometry(&shape, &b, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_like_a_players() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(187.9), "3:07");
        assert_eq!(clock(3729.0), "1:02:09");
        assert_eq!(clock(-3.0), "0:00");
    }

    #[test]
    fn a_colourful_cover_lends_its_colour() {
        let px = |c: &[[u8; 3]]| c.iter().flat_map(|[r, g, b]| [*b, *g, *r, 255]).collect::<Vec<u8>>();
        // Mostly black with some red: red.
        let mut v = vec![[0, 0, 0]; 90];
        v.extend([[230, 20, 30]; 10]);
        let (r, g, b) = tint_of(&px(&v));
        assert!(r > 0.6 && g < 0.2 && b < 0.2, "{r} {g} {b}");
        let (r, g, b) = tint_of(&px(&[[128, 128, 128]; 16]));
        assert!((r - g).abs() < 0.01 && (g - b).abs() < 0.01);
        assert_eq!(tint_of(&[]), (0.5, 0.5, 0.5));
    }
}

/// With a real panel, which only developer builds can make off screen.
#[cfg(all(test, aroot_dev))]
mod panel_tests {
    use super::*;
    use crate::system::media::Timeline;

    fn panel(g: &Gfx, pal: &Palette) -> Panel {
        let mut p = Panel::offscreen(g, true).unwrap();
        p.sample(true);
        (p.kind, p.view) = (Some(PanelKind::Control), CcView::Playing);
        p.mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        (p.anchor, p.top) = ((1860, 1900), 30);
        p.relayout(g, pal);
        p
    }

    fn scrub(p: &Panel) -> Option<(D2D_RECT_F, f64)> {
        p.els.iter().find_map(|e| if let El::Scrub { r, pos, .. } = e { Some((*r, *pos)) } else { None })
    }

    #[test]
    fn the_scrubber_jumps_and_holds_its_place() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = panel(&g, &pal);
        let tl = |pos: f64| Some(Timeline::new(200.0, pos, true));
        let mut m = p.media.clone().unwrap();
        m.playing = false;
        m.timeline = tl(20.0);
        p.media_news(Some(m.clone()));
        p.relayout(&g, &pal);
        let (r, pos) = scrub(&p).unwrap();
        assert_eq!(pos, 20.0);
        p.np_hold((r.left + r.right) / 2.0);
        p.np_values();
        assert!((scrub(&p).unwrap().1 - 100.0).abs() < 0.5);
        p.np_release();
        // The player still tells the old position: the scrubber doesn't jump back.
        p.media_news(Some(m.clone()));
        assert!((p.np_position().unwrap().1 - 100.0).abs() < 0.5);
        // Once it had its time, the player is right.
        p.np.sought = p.np.sought.take().map(|(t, a, b)| (t.checked_sub(std::time::Duration::from_secs(3)).unwrap(), a, b));
        p.media_news(Some(m.clone()));
        assert_eq!(p.np_position().unwrap().1, 20.0);
        // ←/→ on it.
        p.kbd_focus = Some(A_SCRUB);
        assert!(p.np_key(&g, &pal, false));
        assert_eq!(p.np_position().unwrap().1, 25.0);
        // Another track: its own position at once.
        m.title = "Next".into();
        m.timeline = tl(1.0);
        p.media_news(Some(m.clone()));
        assert_eq!(p.np_position().unwrap().1, 1.0);
        // A live stream has no scrubber.
        m.timeline = None;
        p.media_news(Some(m));
        p.relayout(&g, &pal);
        assert!(scrub(&p).is_none());
    }

    #[test]
    fn a_player_keeps_its_id_when_the_list_changes() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = panel(&g, &pal);
        let src = |id: usize, shown: bool| MediaSource { id, app: format!("App {id}"), title: String::new(), playing: true, shown };
        p.media.as_mut().unwrap().sources = vec![src(7, true), src(9, false)];
        p.relayout(&g, &pal);
        p.media.as_mut().unwrap().sources = vec![src(9, false), src(7, true)];
        p.relayout(&g, &pal);
        assert_eq!(p.np.slots, [7, 9]);
        p.np_click(&g, &pal, A_NP_SRC + 1);
        assert!(p.media.as_ref().unwrap().sources.iter().all(|x| x.shown == (x.id == 9)));
    }
}
