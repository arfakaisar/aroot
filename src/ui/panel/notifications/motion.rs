//! How the Notification Center's cards move: every card, header and note is an item with springs
//! for its place and opacity. A layout only says where things belong (`Goal`); what is somewhere
//! else goes there, from where it is and with the speed it has. So a stack fans out, a cleared
//! card fades and the ones below close up, all by the same rule.
//! Reduce Motion: everything is in its place at once, only the fades stay.

use super::*;
use crate::ui::motion::{smooth, snappy, Spring};

/// Stable numbers for the keys of a list that changes: a key keeps its slot, and a freed slot is
/// used again only after all the others (a press never lands on what took its row).
pub(super) struct Slots<K> {
    at: Vec<Option<K>>,
    next: usize,
}

impl<K: PartialEq + Clone> Slots<K> {
    pub fn new(n: usize) -> Self {
        Slots { at: vec![None; n], next: 0 }
    }

    pub fn find(&self, k: &K) -> Option<u32> {
        self.at.iter().position(|a| a.as_ref() == Some(k)).map(|i| i as u32)
    }

    /// The slot of `k` (a new one the first time). None = all are taken.
    pub fn of(&mut self, k: &K) -> Option<u32> {
        if let Some(i) = self.find(k) {
            return Some(i);
        }
        let n = self.at.len();
        let i = (0..n).map(|d| (self.next + d) % n).find(|i| self.at[*i].is_none())?;
        self.at[i] = Some(k.clone());
        self.next = (i + 1) % n;
        Some(i as u32)
    }

    pub fn get(&self, i: u32) -> Option<&K> {
        self.at.get(i as usize)?.as_ref()
    }

    pub fn retain(&mut self, keep: impl Fn(&K) -> bool) {
        for a in &mut self.at {
            if a.as_ref().is_some_and(|k| !keep(k)) {
                *a = None;
            }
        }
    }
}

/// What an item is.
#[derive(Clone)]
pub(super) enum Body {
    /// `text`: None while it is only an edge of its stack (what it had fades). `front` = the
    /// stack's front card, `depth` = cards above it; `acts` = its actions (label, element id).
    Card { text: Option<Rc<CardText>>, icon: crate::ui::notify::Icon, front: u32, depth: usize, acts: Rc<[(&'static str, u32)]> },
    Head { app: Rc<str>, icon: crate::ui::notify::Icon, front: u32, less: u32, clear: u32 },
    Muted { app: Rc<str>, until: Rc<str>, id: u32 },
    Empty,
}

/// Where an item belongs.
pub(super) struct Goal {
    id: u32,
    spot: Spot,
    /// A new item starts here (None: fades in where it belongs).
    pub from: Option<Spot>,
    /// The "3 more" line and the row of actions, 0..1.
    pub more: f32,
    pub acts: f32,
    body: Body,
}

impl Goal {
    pub fn new(id: u32, spot: Spot, body: Body) -> Goal {
        Goal { id, spot, from: None, more: 0.0, acts: 0.0, body }
    }
}

pub(super) struct Item {
    pub id: u32,
    pub y: Spring,
    pub h: Spring,
    pub inset: Spring,
    pub show: Spring,
    pub face: Spring,
    pub more: Spring,
    pub acts: Spring,
    /// Cleared: it fades where it was.
    pub gone: bool,
    pub body: Body,
}

impl Item {
    fn at(id: u32, p: Spot, body: Body) -> Item {
        let at = Spring::at;
        Item { id, y: at(p.y), h: at(p.h), inset: at(p.inset), show: at(p.show), face: at(p.face), more: at(0.0), acts: at(0.0), gone: false, body }
    }

    fn rests(&self) -> bool {
        [&self.y, &self.h, &self.inset, &self.show, &self.face, &self.more, &self.acts].iter().all(|s| s.x == s.target && s.v == 0.0)
    }
}

/// Everything in the list that can move, and the list's height.
#[derive(Default)]
pub(super) struct Moves {
    pub items: Vec<Item>,
    height: Option<Spring>,
    /// The greatest height of the move that runs.
    tall: f32,
}

/// Go to `to`: on the spring, or at once.
fn go(s: &mut Spring, to: f32, jump: bool) {
    if jump {
        *s = Spring::at(to);
    } else {
        s.set(to);
    }
}

impl Moves {
    pub fn height(&self) -> f32 {
        self.height.map_or(0.0, |h| h.x)
    }

    pub fn tall(&self) -> f32 {
        self.tall
    }

    pub fn has(&self, id: u32) -> bool {
        self.items.iter().any(|i| i.id == id && !i.gone)
    }

    pub fn moving(&self) -> bool {
        self.height.is_some_and(|h| h.x != h.target || h.v != 0.0) || self.items.iter().any(|i| !i.rests())
    }

    /// The layout changed: every item goes to its goal (the first layout: is there).
    pub fn aim(&mut self, goals: Vec<Goal>, height: f32, s: f32) {
        self.aim_as(goals, height, s, crate::ui::appearance::reduce_motion());
    }

    fn aim_as(&mut self, goals: Vec<Goal>, height: f32, s: f32, still: bool) {
        let first = self.height.is_none();
        let mut old = std::mem::take(&mut self.items);
        let mut next = Vec::with_capacity(goals.len().max(old.len()));
        for g in goals {
            let mut it = match old.iter().position(|i| i.id == g.id) {
                Some(i) => old.remove(i),
                None if first => {
                    let mut it = Item::at(g.id, g.spot, g.body.clone());
                    (it.more, it.acts) = (Spring::at(g.more), Spring::at(g.acts));
                    it
                }
                None => {
                    // New: out of its stack, or in where it belongs, a touch narrower.
                    let narrow = if still { 0.0 } else { 10.0 * s };
                    let from = g.from.filter(|_| !still).unwrap_or(Spot { inset: g.spot.inset + narrow, show: 0.0, ..g.spot });
                    let mut it = Item::at(g.id, from, g.body.clone());
                    it.more = Spring::at(g.more);
                    it
                }
            };
            it.gone = false;
            go(&mut it.y, g.spot.y, still);
            go(&mut it.h, g.spot.h, still);
            go(&mut it.inset, g.spot.inset, still);
            it.show.set(g.spot.show);
            it.face.set(g.spot.face);
            go(&mut it.more, g.more, still);
            go(&mut it.acts, g.acts, still);
            // An edge keeps the text it had: it fades out on the way.
            let kept = match (&it.body, &g.body) {
                (Body::Card { text, .. }, Body::Card { text: None, .. }) => text.clone(),
                _ => None,
            };
            it.body = g.body;
            if let (Body::Card { text, .. }, Some(k)) = (&mut it.body, kept) {
                *text = Some(k);
            }
            next.push(it);
        }
        // What is left was cleared: it fades, under the others closing up.
        for it in &mut old {
            if !it.gone {
                it.gone = true;
                it.show.set(0.0);
                it.y = Spring::at(it.y.x);
                it.h = Spring::at(it.h.x);
                it.inset.set(it.inset.x + if still { 0.0 } else { 12.0 * s });
            }
        }
        old.append(&mut next);
        self.items = old;
        match &mut self.height {
            Some(h) => go(h, height, still),
            None => self.height = Some(Spring::at(height)),
        }
        // (At rest `tall` is the height; the overshoot isn't counted: the same all the way.)
        self.tall = if self.moving() { self.tall.max(height) } else { height };
    }

    /// One frame. true = something moved in it.
    pub fn step(&mut self, dt: f32) -> bool {
        if !self.moving() {
            return false;
        }
        let (place, fade, quick) = (snappy(0.40), smooth(0.24), smooth(0.18));
        for it in &mut self.items {
            it.y.step(place, dt, 0.25);
            it.h.step(place, dt, 0.25);
            it.inset.step(place, dt, 0.25);
            it.show.step(if it.gone { quick } else { fade }, dt, 0.004);
            it.face.step(fade, dt, 0.004);
            it.more.step(place, dt, 0.004);
            it.acts.step(place, dt, 0.004);
        }
        if let Some(h) = &mut self.height {
            h.step(place, dt, 0.25);
        }
        self.items.retain(|i| i.show.target > 0.0 || i.show.x > 0.003);
        if !self.moving() {
            self.tall = self.height();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(id: u32, y: f32) -> Goal {
        Goal::new(id, Spot { y, h: 50.0, inset: 0.0, show: 1.0, face: 1.0 }, Body::Empty)
    }

    fn settle(m: &mut Moves) -> usize {
        let mut n = 0;
        while m.step(1.0 / 60.0) {
            n += 1;
            assert!(n < 240, "it settles");
        }
        n
    }

    #[test]
    fn a_slot_is_not_used_again_at_once() {
        let mut s = Slots::new(4);
        assert_eq!((s.of(&10), s.of(&11), s.of(&10)), (Some(0), Some(1), Some(0)));
        s.retain(|k| *k != 10);
        assert_eq!(s.get(0), None);
        assert_eq!(s.of(&12), Some(2), "not the slot that was just freed");
        assert_eq!(s.of(&13), Some(3));
        assert_eq!(s.of(&14), Some(0));
        assert_eq!(s.of(&15), None, "all taken");
        assert_eq!(s.find(&11), Some(1));
    }

    #[test]
    fn the_first_layout_does_not_move() {
        let mut m = Moves::default();
        m.aim_as(vec![goal(1, 0.0), goal(2, 60.0)], 110.0, 1.0, false);
        assert!(!m.moving());
        assert_eq!(m.height(), 110.0);
        // The same again: still nothing.
        m.aim_as(vec![goal(1, 0.0), goal(2, 60.0)], 110.0, 1.0, false);
        assert!(!m.moving() && !m.step(0.016));
    }

    #[test]
    fn a_cleared_card_fades_and_the_rest_closes_up() {
        let mut m = Moves::default();
        m.aim_as(vec![goal(1, 0.0), goal(2, 60.0)], 110.0, 1.0, false);
        m.aim_as(vec![goal(2, 0.0)], 50.0, 1.0, false);
        assert!(m.moving() && !m.has(1) && m.has(2));
        assert_eq!(m.items.len(), 2, "it is still there, fading");
        assert_eq!(m.tall(), 110.0);
        m.step(1.0 / 60.0);
        let two = m.items.iter().find(|i| i.id == 2).unwrap();
        assert!(two.y.x > 0.0 && two.y.x < 60.0);
        assert!(settle(&mut m) > 5);
        assert_eq!(m.items.len(), 1);
        assert_eq!((m.items[0].y.x, m.height(), m.tall()), (0.0, 50.0, 50.0));
    }

    #[test]
    fn reduce_motion_only_fades() {
        let mut m = Moves::default();
        m.aim_as(vec![goal(1, 0.0)], 50.0, 1.0, true);
        let mut late = goal(3, 60.0);
        late.from = Some(Spot { y: 0.0, h: 50.0, inset: 20.0, show: 1.0, face: 0.0 });
        m.aim_as(vec![goal(1, 120.0), late], 170.0, 1.0, true);
        assert_eq!(m.height(), 170.0);
        for i in &m.items {
            assert_eq!((i.y.x, i.inset.x), (i.y.target, 0.0));
        }
        assert_eq!(m.items[1].show.x, 0.0);
        settle(&mut m);
        assert_eq!(m.items[1].show.x, 1.0);
    }

    #[test]
    fn a_card_deep_in_a_stack_goes_once_it_arrived() {
        let mut m = Moves::default();
        m.aim_as(vec![goal(1, 0.0), goal(2, 60.0)], 110.0, 1.0, false);
        let mut deep = goal(2, 14.0);
        deep.spot.show = 0.0;
        m.aim_as(vec![goal(1, 0.0), deep], 64.0, 1.0, false);
        settle(&mut m);
        assert_eq!(m.items.len(), 1);
    }
}
