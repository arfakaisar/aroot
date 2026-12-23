//! The Notification Center panel: the upcoming dates from the vault, the muted apps and the
//! notifications, one stack per app (newest first). It slides in from the screen's right edge
//! under the menu bar (`anim.rs`, `slide_dx`); Reduce Motion: a fade.
//!
//! A stack is its newest card with the edges of two more behind it; a click fans it out below a
//! header with Show Less (macOS). Everything is in one list that scrolls (`scroll.rs`), so every
//! notification can be reached. Where cards are, how they move and what they look like:
//! `motion.rs` (springs per card) and `card.rs` (the elements and their drawing).

use std::rc::Rc;

use super::*;
use crate::ui::notify::{Group, MuteView, NoteView, Request};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_APPS, VK_BACK, VK_DELETE, VK_END, VK_HOME};

mod card;
mod motion;
#[cfg(aroot_dev)]
mod shots;

use card::CardText;
pub(super) use card::NcEl;
use crate::ui::motion::{snappy, Spring};
use motion::{Body, Goal, Moves, Slots};
#[cfg(aroot_dev)]
pub use shots::{render_nc_shot, NcShot};

/// Element ids 2000..2800 belong to this module. Slots, not row numbers: a notification keeps
/// its id while the list changes around it (a press, the hover and the focus stay on it).
const A_NC_CLEAR_ALL: u32 = 2000;
const A_NC_WINDOWS: u32 = 2001;
/// + action (`ACT_*`) of the card whose actions show.
const A_NC_ACT: u32 = 2010;
const ACT_OPEN: u32 = 0;
const ACT_MUTE: u32 = 1;
const ACT_CLEAR: u32 = 2;
/// + app slot: Unmute.
const A_NC_UNMUTE: u32 = 2020;
/// + app slot: a fanned-out stack's clear button.
const A_NC_GROUP: u32 = 2100;
/// + notification slot.
const A_NC_NOTE: u32 = 2200;
/// + notification slot: the card's close button (on hover).
const A_NC_DISMISS: u32 = 2400;
/// + app slot: Show Less.
const A_NC_LESS: u32 = 2600;
/// Not clickable, only names for what moves: + app slot (header, muted app), "No Notifications".
const A_NC_HEAD: u32 = 2664;
const A_NC_MUTED: u32 = 2730;
const A_NC_NONE: u32 = 2799;
const A_NC_END: u32 = 2800;
/// Slots: at most 64 notifications are kept, of at most as many apps.
const NOTE_SLOTS: usize = (A_NC_DISMISS - A_NC_NOTE) as usize;
const APP_SLOTS: usize = 64;

/// The card's close button: radius and its centre's inset from the card's top-left corner
/// (on the corner's curve, as on a banner).
const DISMISS_R: f32 = 9.0;
const DISMISS_AT: f32 = 6.0;
/// Width (DIP): a banner's width (344) less the panel's own inset.
const NC_W: f32 = 340.0;
/// Panel edge to card, card edge to its content, between cards, between apps.
const PAD: f32 = 8.0;
const INNER: f32 = 12.0;
const GAP: f32 = 6.0;
const GROUP_GAP: f32 = 10.0;
/// The edges of a stack: cards that show behind the front one, how far each comes out below the
/// one before it and how much narrower it is on each side.
const EDGES: usize = 2;
const EDGE_DROP: f32 = 7.0;
const EDGE_IN: f32 = 10.0;
/// A fanned-out stack's header, the "3 more" line of a stack, a card's row of actions, a muted app.
const HEAD_H: f32 = 30.0;
const MORE_H: f32 = 16.0;
const ACTS_H: f32 = 32.0;
const MUTED_H: f32 = 44.0;
/// Room above the first card: its close button reaches over the corner.
const LIST_PAD: f32 = 4.0;

pub(super) fn owns(id: u32) -> bool {
    (A_NC_CLEAR_ALL..A_NC_END).contains(&id)
}

fn is_card(id: u32) -> bool {
    (A_NC_NOTE..A_NC_DISMISS).contains(&id)
}

/// What the Notification Center keeps while it is open.
pub(super) struct Nc {
    groups: Vec<Group>,
    mutes: Vec<MuteView>,
    /// Which notification / app an element id belongs to.
    notes: Slots<u64>,
    apps: Slots<String>,
    /// The apps whose stack is fanned out.
    open: Vec<String>,
    /// The notification whose actions show (right-click, the menu key).
    acts: Option<u64>,
    /// The stack that was just fanned out or closed: its cards start from the stack, and it
    /// stays in view.
    turned: Option<String>,
    moves: Moves,
    /// The list on its way to the stack just turned (px from its top).
    glide: Option<Spring>,
    /// The panel's greatest height (px) during the move that runs.
    tall: f32,
    /// Each card's text laid out once (a frame only draws it, a scroll doesn't measure it again).
    texts: Vec<card::Cached>,
    text_scale: f32,
}

impl Default for Nc {
    fn default() -> Self {
        Nc {
            groups: Vec::new(),
            mutes: Vec::new(),
            notes: Slots::new(NOTE_SLOTS),
            apps: Slots::new(APP_SLOTS),
            open: Vec::new(),
            acts: None,
            turned: None,
            moves: Moves::default(),
            glide: None,
            tall: 0.0,
            texts: Vec::new(),
            text_scale: 0.0,
        }
    }
}

impl Nc {
    /// Opened (again): every stack closed, nothing moving. The list itself stays.
    pub fn reset(&mut self) {
        self.open.clear();
        self.acts = None;
        self.turned = None;
        self.moves = Moves::default();
        self.glide = None;
    }

    /// The user scrolls: from here on the list is where they put it.
    pub fn stop_glide(&mut self) {
        self.glide = None;
    }

    /// Hidden: what only drawing needs goes.
    pub fn release(&mut self) {
        self.reset();
        self.texts = Vec::new();
    }

    fn group_of(&self, note: u64) -> Option<&Group> {
        self.groups.iter().find(|g| g.notes.iter().any(|n| n.id == note))
    }

    fn is_open(&self, g: &Group) -> bool {
        g.notes.len() > 1 && self.open.contains(&g.key)
    }

    /// The notification behind a card (or its close button) with this element id.
    fn note_at(&self, id: u32) -> Option<u64> {
        let slot = match id {
            n if is_card(n) => n - A_NC_NOTE,
            n if (A_NC_DISMISS..A_NC_LESS).contains(&n) => n - A_NC_DISMISS,
            _ => return None,
        };
        self.notes.get(slot).copied()
    }

    /// The card's element id of a notification.
    fn card_of(&self, note: u64) -> Option<u32> {
        self.notes.find(&note).map(|k| A_NC_NOTE + k)
    }

    /// Clearing this card: the whole stack while it is closed (its other cards don't show).
    fn clear(&self, note: u64) -> Option<Request> {
        let g = self.group_of(note)?;
        Some(if g.notes.len() > 1 && !self.is_open(g) { Request::ClearGroup(g.key.clone()) } else { Request::Dismiss(note) })
    }
}

/// Where a card goes (px, from the group's top).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Spot {
    y: f32,
    h: f32,
    inset: f32,
    /// Opacity of the card and of what is on it.
    show: f32,
    face: f32,
}

impl Spot {
    /// In plain sight, as wide as the list.
    fn full(y: f32, h: f32) -> Spot {
        Spot { y, h, inset: 0.0, show: 1.0, face: 1.0 }
    }
}

/// The card `i` of a closed stack whose front card is `front` high.
fn stacked(i: usize, front: f32, s: f32) -> Spot {
    let k = i.min(EDGES) as f32;
    Spot { y: k * EDGE_DROP * s, h: front, inset: k * EDGE_IN * s, show: (i <= EDGES) as u8 as f32, face: (i == 0) as u8 as f32 }
}

/// Cards of `heights`, fanned out under their header or stacked: the spots and the group's height.
fn spots(heights: &[f32], open: bool, s: f32) -> (Vec<Spot>, f32) {
    if !open {
        let front = heights.first().copied().unwrap_or(0.0);
        let edges = heights.len().saturating_sub(1).min(EDGES) as f32;
        return ((0..heights.len()).map(|i| stacked(i, front, s)).collect(), front + edges * EDGE_DROP * s);
    }
    let mut y = HEAD_H * s;
    let mut v = Vec::with_capacity(heights.len());
    for &h in heights {
        v.push(Spot::full(y, h));
        y += h + GAP * s;
    }
    (v, y - GAP * s)
}

impl Panel {
    /// What the Notification Center lists (the app sets it before it opens and after anything in
    /// the list changed; then `refresh`).
    pub fn set_notifications(&mut self, groups: Vec<Group>, mutes: Vec<MuteView>) {
        let nc = &mut self.nc;
        (nc.groups, nc.mutes) = (groups, mutes);
        let (g, m) = (&nc.groups, &nc.mutes);
        let listed = |id: u64| g.iter().any(|g| g.notes.iter().any(|n| n.id == id));
        nc.open.retain(|k| g.iter().any(|g| g.key == *k && g.notes.len() > 1));
        nc.acts = nc.acts.filter(|a| listed(*a));
        nc.texts.retain(|t| listed(t.note));
        nc.notes.retain(|id| listed(*id));
        nc.apps.retain(|k| g.iter().any(|g| g.key == *k) || m.iter().any(|m| m.key == *k));
    }

    pub(super) fn build_notifications(&mut self, g: &Gfx) -> (f32, f32) {
        self.ensure_fonts(g);
        let s = self.s;
        let w = NC_W;
        let (p, wr) = (PAD * s, w * s - PAD * s);
        // Room below the bar: a longer list scrolls.
        let max_h = ((self.mon.bottom - self.top) as f32 - 24.0 * s).max(200.0 * s);

        // ---- header: "Notifications"           [Clear All]
        let mut y = 10.0 * s;
        let hh = 26.0 * s;
        self.text(rf(p + 6.0 * s, y, wr - 90.0 * s, y + hh), "Notifications", Font::Title, false, Align::Left);
        if !self.nc.groups.is_empty() {
            let bw = 74.0 * s;
            let r = rf(wr - bw, y + 2.0 * s, wr, y + hh - 2.0 * s);
            self.els.push(El::Button { r, t: "Clear All".into(), style: Btn::Plain, id: A_NC_CLEAR_ALL });
        }
        y += hh + 4.0 * s;

        // ---- the list: dates, muted apps, notifications
        let top = y;
        let slot = self.list_begin(scroll::List::Notes);
        let mut cy = LIST_PAD * s;
        let events: Vec<crate::features::CalEvent> = self.cal_events.iter().take(3).cloned().collect();
        if !events.is_empty() {
            let (inner, ct) = (INNER * s, top + cy);
            let ch = (28.0 + 38.0 * events.len() as f32 + 6.0) * s;
            self.els.push(El::Card(rf(p, ct, wr, ct + ch)));
            self.text(rf(p + inner, ct + 9.0 * s, wr - inner, ct + 25.0 * s), "Upcoming", Font::SmallBold, true, Align::Left);
            let mut yy = ct + 28.0 * s;
            for (i, e) in events.iter().enumerate() {
                yy = self.upcoming_row(rf(p + 4.0 * s, yy, wr - 4.0 * s, yy), p + inner, wr - inner, e, A_CAL_EVENT + i as u32);
            }
            cy += ch + GROUP_GAP * s;
        }
        let (goals, total, turned) = self.nc_goals(g, cy);
        self.nc.moves.aim(goals, total, s);
        self.nc_emit(top);

        // (Companion mode's link to Windows' own center stays below the list, always in reach.)
        let foot = if self.nc_windows_link { 38.0 * s } else { 0.0 };
        let room = max_h - top - foot - 4.0 * s;
        let content = self.nc.moves.height();
        // The stack just turned stays in view: as much of it as there is room for, its top first.
        let k = scroll::List::Notes as usize;
        let most = |c: f32| (c - room).max(0.0);
        let mut off = self.nc.glide.map_or(self.lists.offset(k) * s, |g| g.x);
        if let Some((a, b)) = turned {
            let to = off.max(b - room.min(total)).min(a).clamp(0.0, most(total));
            if crate::ui::appearance::reduce_motion() {
                self.nc.glide = None;
                off = to;
            } else if (to - off).abs() > 0.5 {
                // With the cards, not in one jump.
                let mut m = self.nc.glide.unwrap_or(Spring::at(off));
                m.set(to);
                self.nc.glide = Some(m);
            }
        }
        self.lists.set_offset(k, off.clamp(0.0, most(total).max(most(content))) / s);
        y = self.list_end_px(slot, w, top, content, room);
        // (The same number on every frame of a move, with room for the spring's overshoot.)
        let list_h = |c: f32| c.min(room);
        let extra = list_h(self.nc.moves.tall() * 1.01) - list_h(content);

        // ---- companion mode: Windows keeps its own toasts
        if self.nc_windows_link {
            y += 2.0 * s;
            self.els.push(El::Sep(p + 6.0 * s, wr - 6.0 * s, y));
            y += 4.0 * s;
            y = self.row(y, w, G_BELL, "Windows Notifications…", A_NC_WINDOWS);
            y += 2.0 * s;
        }
        self.nc.tall = (y + 4.0 * s + extra).round();
        if self.nc_moving() {
            self.anim_kick = true;
        }
        (w, y + 4.0 * s)
    }

    /// Where everything after the dates belongs, from `y` (px in the list): the goals, the list's
    /// height, and the span of the stack that was just turned.
    fn nc_goals(&mut self, g: &Gfx, mut y: f32) -> (Vec<Goal>, f32, Option<(f32, f32)>) {
        let s = self.s;
        if (self.nc.text_scale - s).abs() > 0.001 {
            // Another scale: laid out again, without a move.
            self.nc.texts.clear();
            self.nc.text_scale = s;
            self.nc.moves = Moves::default();
            self.nc.glide = None;
        }
        let mut out = Vec::new();
        let turned = self.nc.turned.take();
        let mut span = None;
        for m in &self.nc.mutes {
            let Some(k) = self.nc.apps.of(&m.key) else { continue };
            let body = Body::Muted { app: m.app.as_str().into(), until: format!("Muted until {}", m.until).into(), id: A_NC_UNMUTE + k };
            out.push(Goal::new(A_NC_MUTED + k, Spot::full(y, MUTED_H * s), body));
            y += (MUTED_H + GROUP_GAP) * s;
        }
        let groups = std::mem::take(&mut self.nc.groups);
        if groups.is_empty() {
            out.push(Goal::new(A_NC_NONE, Spot::full(y, 64.0 * s), Body::Empty));
            y += (64.0 + GROUP_GAP) * s;
        }
        for grp in &groups {
            let open = self.nc.is_open(grp);
            let Some(k) = self.nc.apps.of(&grp.key) else { continue };
            let ids: Vec<u32> = grp.notes.iter().filter_map(|n| self.nc.notes.of(&n.id)).map(|k| A_NC_NOTE + k).collect();
            if ids.len() != grp.notes.len() || ids.is_empty() {
                continue;
            }
            let stack = !open && ids.len() > 1;
            // A closed stack only needs its front card's text.
            let texts: Vec<Rc<CardText>> = (0..if open { ids.len() } else { 1 }).map(|i| self.nc_text(g, grp, i)).collect();
            let acts = |n: &NoteView| (self.nc.acts == Some(n.id)) as u8 as f32;
            let more = stack as u8 as f32;
            let heights: Vec<f32> = grp.notes.iter().enumerate().map(|(i, n)| texts.get(i).map_or(0.0, |t| t.h + (acts(n) * ACTS_H + more * MORE_H) * s)).collect();
            let (at, h) = spots(&heights, open, s);
            let just = turned.as_ref() == Some(&grp.key);
            if just {
                span = Some((y - LIST_PAD * s, y + h + LIST_PAD * s));
            }
            if open {
                let body = Body::Head { app: grp.app.as_str().into(), icon: grp.icon.clone(), front: ids[0], less: A_NC_LESS + k, clear: A_NC_GROUP + k };
                out.push(Goal::new(A_NC_HEAD + k, Spot::full(y, HEAD_H * s), body));
            }
            for (i, n) in grp.notes.iter().enumerate() {
                // Deep in a closed stack: only while it still goes there.
                if at[i].show == 0.0 && !self.nc.moves.has(ids[i]) {
                    continue;
                }
                let mut row = vec![(if grp.muted { "Unmute" } else { "Mute 1 Hour" }, A_NC_ACT + ACT_MUTE), (if stack { "Clear All" } else { "Clear" }, A_NC_ACT + ACT_CLEAR)];
                if n.opens && !stack {
                    row.insert(0, ("Open", A_NC_ACT + ACT_OPEN));
                }
                let body = Body::Card { text: texts.get(i).cloned(), icon: n.icon.clone(), front: ids[0], depth: i, acts: row.into() };
                let mut goal = Goal::new(ids[i], Spot { y: y + at[i].y, ..at[i] }, body);
                goal.more = if i == 0 { more } else { 0.0 };
                goal.acts = acts(n);
                if just && open {
                    // Out of the stack it was in.
                    let from = stacked(i, heights[0] + MORE_H * s, s);
                    goal.from = Some(Spot { y: y + from.y, ..from });
                }
                out.push(goal);
            }
            y += h + GROUP_GAP * s;
        }
        self.nc.groups = groups;
        (out, y - (GROUP_GAP - LIST_PAD) * s, span)
    }

    /// The elements of everything that moves, where it is now; the list starts at `top`.
    fn nc_emit(&mut self, top: f32) {
        let s = self.s;
        let (p, wr) = (PAD * s, (NC_W - PAD) * s);
        let items = std::mem::take(&mut self.nc.moves.items);
        // The card above in the same stack, and where it ends: what it covers of the next one
        // isn't drawn (the cards are glass: it would show through).
        let mut above: Option<(u32, f32)> = None;
        for it in &items {
            let a = it.show.x.clamp(0.0, 1.0);
            // Whole pixels: the clips are exact and the text stays sharp.
            let y = (top + it.y.x).round();
            let r = rf((p + it.inset.x).round(), y, (wr - it.inset.x).round(), y + it.h.x.round());
            if a <= 0.003 || r.right - r.left < 8.0 * s {
                continue;
            }
            let live = |id: u32| if it.gone { 0 } else { id };
            match &it.body {
                Body::Muted { app, until, id } => {
                    self.els.push(El::Nc(NcEl::Muted { r, app: app.clone(), until: until.clone(), a }));
                    let (x, bh) = (r.right - INNER * s, 24.0 * s);
                    let cy = ((r.top + r.bottom - bh) / 2.0).round();
                    self.els.push(El::Nc(NcEl::Button { r: rf(x - 68.0 * s, cy, x, cy + bh), end: r.bottom, t: Some("Unmute"), id: live(*id), a }));
                }
                Body::Empty => self.els.push(El::Nc(NcEl::Empty { r, a })),
                Body::Head { app, icon, front, less, clear } => {
                    // It comes out from under the front card, and goes back there.
                    let end = items.iter().find(|c| c.id == *front).map_or(r.bottom, |c| (top + c.y.x).round());
                    self.els.push(El::Nc(NcEl::Head { r, end, app: app.clone(), icon: icon.clone(), a }));
                    let (cy, d) = (r.top + 2.0 * s, 22.0 * s);
                    let x = r.right - 2.0 * s;
                    let l = x - d - 6.0 * s;
                    self.els.push(El::Nc(NcEl::Button { r: rf(l - 76.0 * s, cy, l, cy + d), end, t: Some("Show Less"), id: live(*less), a }));
                    self.els.push(El::Nc(NcEl::Button { r: rf(x - d, cy, x, cy + d), end, t: None, id: live(*clear), a }));
                }
                Body::Card { text, icon, front, depth, acts } => {
                    let mut clip = r.top;
                    if !it.gone {
                        if let Some((_, bottom)) = above.filter(|(f, _)| f == front && *depth > 0) {
                            clip = clip.max(bottom);
                        }
                        above = Some((*front, r.bottom.max(clip)));
                    }
                    if r.bottom - clip < 0.5 {
                        continue;
                    }
                    let face = it.face.x.clamp(0.0, 1.0);
                    // The edges of a stack are a little fainter, one after the other.
                    let a = a * (1.0 - 0.2 * (*depth).min(EDGES) as f32 * (1.0 - face));
                    let on = !it.gone && it.face.target > 0.5;
                    // A stack's edges belong to its front card.
                    let hit = match () {
                        _ if it.gone || it.show.target < 0.5 => 0,
                        _ if on => it.id,
                        _ => *front,
                    };
                    let id = if on { it.id } else { 0 };
                    let more = it.more.x.clamp(0.0, 1.0);
                    self.els.push(El::Nc(NcEl::Card(card::Card { r, clip, id, hit, a, face, more, icon: icon.clone(), text: text.clone() })));
                    let k = it.acts.x.clamp(0.0, 1.0);
                    if let (true, Some(t)) = (on && k > 0.02, text) {
                        let ty = (r.top + t.h + (it.more.x * MORE_H - 4.0) * s).round();
                        let (l, gap) = (r.left + INNER * s, 6.0 * s);
                        let bw = (r.right - INNER * s - l - (acts.len() - 1) as f32 * gap) / acts.len() as f32;
                        for (i, (t, id)) in acts.iter().enumerate() {
                            let x = l + i as f32 * (bw + gap);
                            self.els.push(El::Nc(NcEl::Button { r: rf(x, ty, x + bw, ty + 24.0 * s), end: r.bottom, t: Some(t), id: *id, a: a * k }));
                        }
                    }
                    // Last, so it takes the pointer before the card under it.
                    if on && it.show.x > 0.9 {
                        let (cx, cy, d) = (r.left + DISMISS_AT * s, r.top + DISMISS_AT * s, DISMISS_R * s);
                        self.els.push(El::Dismiss { r: rf(cx - d, cy - d, cx + d, cy + d), row: it.id, id: it.id - A_NC_NOTE + A_NC_DISMISS });
                    }
                }
            }
        }
        self.nc.moves.items = items;
    }

    /// One frame of the cards' springs. true = lay out again (the last frame included).
    pub(super) fn nc_step(&mut self, dt: f32) -> bool {
        if self.kind != Some(PanelKind::Notifications) {
            return false;
        }
        let mut moved = self.nc.moves.step(dt);
        if let Some(m) = &mut self.nc.glide {
            moved = true;
            if !m.step(snappy(0.40), dt, 0.25) {
                self.lists.set_offset(scroll::List::Notes as usize, m.x / self.s);
                self.nc.glide = None;
            }
        }
        moved
    }

    pub(super) fn nc_moving(&self) -> bool {
        self.kind == Some(PanelKind::Notifications) && (self.nc.moves.moving() || self.nc.glide.is_some())
    }

    /// The panel's greatest height while the list grows or shrinks: the window keeps that size
    /// (its extra rows are transparent) instead of being made again every frame.
    pub(super) fn nc_tall(&self) -> f32 {
        if !self.nc_moving() {
            return 0.0;
        }
        self.nc.tall
    }

    // ------------------------------------------------------------ input

    /// Fan the stack `key` out, or close it.
    fn nc_turn(&mut self, g: &Gfx, pal: &Palette, key: &str, open: bool) {
        self.nc.open.retain(|k| k != key);
        if open {
            self.nc.open.push(key.to_string());
        }
        self.nc.acts = None;
        self.nc.turned = Some(key.to_string());
        // The header's buttons come and go: the focus is on the front card.
        if self.kbd_focus.is_some() {
            let front = self.nc.groups.iter().find(|g| g.key == key).and_then(|g| g.notes.first()).map(|n| n.id);
            self.kbd_focus = front.and_then(|n| self.nc.card_of(n));
        }
        self.hover = None;
        self.relayout(g, pal);
    }

    /// Show a card's actions, or put them away.
    fn nc_actions(&mut self, g: &Gfx, pal: &Palette, note: u64) {
        self.nc.acts = (self.nc.acts != Some(note)).then_some(note);
        self.relayout(g, pal);
    }

    /// A click on one of this module's elements.
    pub(super) fn nc_click(&mut self, g: &Gfx, pal: &Palette, id: u32) -> Option<Ext> {
        let app = |k: u32| self.nc.apps.get(k).cloned();
        let r = match id {
            A_NC_CLEAR_ALL => Request::ClearAll,
            A_NC_WINDOWS => Request::Windows,
            n if (A_NC_ACT..A_NC_UNMUTE).contains(&n) => {
                let note = self.nc.acts?;
                let clear = self.nc.clear(note)?;
                self.nc.acts = None;
                let grp = self.nc.group_of(note)?;
                match n - A_NC_ACT {
                    ACT_OPEN => Request::Open(note),
                    ACT_MUTE if grp.muted => Request::Unmute(grp.key.clone()),
                    ACT_MUTE => Request::Mute(grp.key.clone(), grp.app.clone()),
                    _ => clear,
                }
            }
            n if (A_NC_UNMUTE..A_NC_GROUP).contains(&n) => Request::Unmute(app(n - A_NC_UNMUTE)?),
            n if (A_NC_GROUP..A_NC_NOTE).contains(&n) => Request::ClearGroup(app(n - A_NC_GROUP)?),
            n if (A_NC_LESS..A_NC_HEAD).contains(&n) => {
                let key = app(n - A_NC_LESS)?;
                self.nc_turn(g, pal, &key, false);
                return None;
            }
            n => {
                let note = self.nc.note_at(n)?;
                if !is_card(n) {
                    self.nc.clear(note)?
                } else {
                    let grp = self.nc.group_of(note)?;
                    if grp.notes.len() > 1 && !self.nc.is_open(grp) {
                        let key = grp.key.clone();
                        self.nc_turn(g, pal, &key, true);
                        return None;
                    }
                    Request::Open(note)
                }
            }
        };
        Some(Ext::Notify(r))
    }

    /// Right-click on a card: its actions (Open, Mute, Clear).
    pub(super) fn nc_rclick(&mut self, g: &Gfx, pal: &Palette, x: f32, y: f32) {
        if let Some(note) = self.hit(x, y).filter(|id| is_card(*id)).and_then(|id| self.nc.note_at(id)) {
            self.nc_actions(g, pal, note);
        }
    }

    /// Keys the Notification Center handles itself: ↑/↓ from card to card, → and ← fan a stack
    /// out and close it, Delete clears, the menu key shows the actions, Home / End / Page keys
    /// scroll. None = the panel's usual keys (Tab, Return on a date).
    pub(super) fn nc_key(&mut self, g: &Gfx, pal: &Palette, vk: u16) -> Option<Option<Ext>> {
        let vk = VIRTUAL_KEY(vk);
        let note = self.kbd_focus.and_then(|f| self.nc.note_at(f));
        match vk {
            VK_UP | VK_DOWN => {
                // (The close buttons are Tab's and Delete's.)
                let ids: Vec<u32> = self.els.iter().filter(|e| !matches!(e, El::Dismiss { .. })).filter_map(|e| e.rect_id()).map(|r| r.1).collect();
                let n = ids.len() as i32;
                if n == 0 {
                    return Some(None);
                }
                let back = vk == VK_UP;
                let cur = self.kbd_focus.map(|f| note.and_then(|n| self.nc.card_of(n)).unwrap_or(f)).and_then(|f| ids.iter().position(|i| *i == f));
                let i = match cur {
                    Some(c) => (c as i32 + if back { -1 } else { 1 }).rem_euclid(n),
                    None if back => n - 1,
                    None => 0,
                };
                let id = ids[i as usize];
                self.kbd_focus = Some(id);
                self.list_follow_focus(id);
                self.render(g, pal);
            }
            VK_LEFT | VK_RIGHT => {
                let open = vk == VK_RIGHT;
                let grp = note.and_then(|n| self.nc.group_of(n)).filter(|g| g.notes.len() > 1 && self.nc.is_open(g) != open);
                if let Some(key) = grp.map(|g| g.key.clone()) {
                    self.nc_turn(g, pal, &key, open);
                }
            }
            VK_DELETE | VK_BACK => {
                let r = note.and_then(|n| self.nc.clear(n))?;
                // The focus goes on to the next card (at the end: the one before).
                let gone = |id: u32| match &r {
                    Request::ClearGroup(k) => self.nc.note_at(id).and_then(|n| self.nc.group_of(n)).is_some_and(|g| g.key == *k),
                    _ => self.nc.note_at(id) == note,
                };
                let cards: Vec<u32> = self.els.iter().filter_map(|e| e.rect_id()).map(|r| r.1).filter(|id| is_card(*id)).collect();
                let at = cards.iter().position(|id| gone(*id)).unwrap_or(0);
                let next = cards[at..].iter().chain(cards[..at].iter().rev()).copied().find(|id| !gone(*id));
                self.kbd_focus = next;
                return Some(Some(Ext::Notify(r)));
            }
            VK_APPS => {
                if let Some(n) = note {
                    self.nc_actions(g, pal, n);
                }
            }
            VK_SPACE | VK_RETURN => {
                let id = self.kbd_focus.filter(|f| owns(*f))?;
                return Some(self.nc_click(g, pal, id));
            }
            VK_HOME => self.list_page(g, pal, f32::MIN),
            VK_END => self.list_page(g, pal, f32::MAX),
            VK_PRIOR => self.list_page(g, pal, -0.85),
            VK_NEXT => self.list_page(g, pal, 0.85),
            _ => return None,
        }
        Some(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_is_a_card_and_two_edges() {
        let (v, h) = spots(&[60.0, 0.0, 0.0, 0.0, 0.0], false, 1.0);
        assert_eq!(h, 60.0 + 2.0 * EDGE_DROP);
        assert_eq!(v.iter().map(|c| c.show).collect::<Vec<_>>(), [1.0, 1.0, 1.0, 0.0, 0.0]);
        assert_eq!(v.iter().map(|c| c.face).sum::<f32>(), 1.0, "only the front card says anything");
        assert!(v.windows(2).all(|c| c[1].y >= c[0].y && c[1].inset >= c[0].inset));
        // Two notifications: one edge. One: just the card.
        assert_eq!(spots(&[60.0, 0.0], false, 2.0).1, 60.0 + EDGE_DROP * 2.0);
        assert_eq!(spots(&[60.0], false, 1.0).1, 60.0);
    }

    #[test]
    fn fanned_out_cards_never_overlap() {
        let (v, h) = spots(&[60.0, 80.0, 56.0], true, 1.0);
        assert_eq!(v[0].y, HEAD_H);
        for c in v.windows(2) {
            assert_eq!(c[1].y, c[0].y + c[0].h + GAP);
        }
        assert_eq!(h, v[2].y + v[2].h);
        assert!(v.iter().all(|c| c.show == 1.0 && c.face == 1.0 && c.inset == 0.0));
    }

    #[test]
    fn id_ranges_do_not_meet() {
        let apps = APP_SLOTS as u32;
        for (from, to) in [(A_NC_UNMUTE, A_NC_GROUP), (A_NC_GROUP, A_NC_NOTE), (A_NC_LESS, A_NC_HEAD), (A_NC_HEAD, A_NC_MUTED), (A_NC_MUTED, A_NC_NONE)] {
            assert!(from + apps <= to, "{from}..{to}");
        }
        assert_eq!(A_NC_LESS - A_NC_DISMISS, NOTE_SLOTS as u32);
        const { assert!(NOTE_SLOTS > 2 * crate::ui::notify::MAX_NOTES) };
        const { assert!(APP_SLOTS >= crate::ui::notify::MAX_NOTES) };
    }
}
