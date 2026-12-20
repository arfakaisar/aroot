//! The order of the menu bar's status items (`extras_order`, HIG Menu Bar C4): Alt + drag moves
//! one, the others glide out of its way. As on macOS the clock and Control Center stay at the
//! right end. Here: the order itself (pure, unit tested) and the glide; the mouse is in
//! `app/bar_drag.rs`.

use crate::ui::bar::Seg;
use crate::ui::motion::Spring;

/// A status item that can be moved.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Item {
    Focus,
    Input,
    Battery,
    Wifi,
    Search,
}

pub const COUNT: usize = 5;

/// How every status item stands in the bar, left to right.
pub type Order = [Item; COUNT];

pub const DEFAULT: Order = [Item::Focus, Item::Input, Item::Battery, Item::Wifi, Item::Search];

impl Item {
    /// Its name in `extras_order`.
    pub fn name(self) -> &'static str {
        match self {
            Item::Focus => "focus",
            Item::Input => "input",
            Item::Battery => "battery",
            Item::Wifi => "wifi",
            Item::Search => "spotlight",
        }
    }

    pub fn seg(self) -> Seg {
        match self {
            Item::Focus => Seg::Focus,
            Item::Input => Seg::Input,
            Item::Battery => Seg::Battery,
            Item::Wifi => Seg::Wifi,
            Item::Search => Seg::Search,
        }
    }

    pub fn of(seg: Seg) -> Option<Item> {
        DEFAULT.into_iter().find(|i| i.seg() == seg)
    }
}

/// The order `names` ask for. Unknown names and repeats count for nothing; an item that isn't
/// named comes after the one it follows by default (so a file from before a new item still works).
pub fn order(names: &[String]) -> Order {
    let mut v: Vec<Item> = Vec::with_capacity(COUNT);
    for n in names {
        if let Some(i) = DEFAULT.into_iter().find(|i| i.name().eq_ignore_ascii_case(n.trim())) {
            if !v.contains(&i) {
                v.push(i);
            }
        }
    }
    for (k, i) in DEFAULT.into_iter().enumerate() {
        if !v.contains(&i) {
            let at = k.checked_sub(1).and_then(|p| v.iter().position(|x| *x == DEFAULT[p])).map_or(0, |p| p + 1);
            v.insert(at, i);
        }
    }
    std::array::from_fn(|k| v[k])
}

/// `extras_order` for `order`: names this version doesn't know (a newer one's) are kept at the end.
pub fn names(order: &Order, old: &[String]) -> Vec<String> {
    let known = |n: &String| DEFAULT.iter().any(|i| i.name().eq_ignore_ascii_case(n.trim()));
    order.iter().map(|i| i.name().to_string()).chain(old.iter().filter(|n| !known(n)).cloned()).collect()
}

/// `all` with `item` where its middle `x` now stands among the others on the bar (`middles`,
/// left to right). Items that don't show keep their neighbours.
pub fn moved<T: Copy + PartialEq>(all: &[T], item: T, x: f32, middles: &[(T, f32)]) -> Vec<T> {
    let others: Vec<(T, f32)> = middles.iter().copied().filter(|m| m.0 != item).collect();
    let mut v: Vec<T> = all.iter().copied().filter(|i| *i != item).collect();
    let passed = others.iter().filter(|m| m.1 < x).count();
    let at = match passed.checked_sub(1) {
        Some(k) => v.iter().position(|i| *i == others[k].0).map(|p| p + 1),
        None => others.first().and_then(|o| v.iter().position(|i| *i == o.0)),
    };
    v.insert(at.unwrap_or(v.len()), item);
    v
}

/// `pins` (tray icons by pin key) with the icons in the bar in the order `shown`: icons of apps
/// that don't run now keep their places, the ones that weren't pinned yet come at the end.
pub fn pins(pins: &[String], shown: &[String]) -> Vec<String> {
    let mut want: Vec<&String> = Vec::new();
    for s in shown {
        if !want.contains(&s) {
            want.push(s);
        }
    }
    let mut next = want.clone().into_iter();
    let mut v: Vec<String> = pins.iter().filter_map(|p| if want.contains(&p) { next.next().cloned() } else { Some(p.clone()) }).collect();
    v.extend(next.cloned());
    v
}

/// What moves in the bar: a status item, or a tray icon by its id.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Item(Item),
    Tray(u64),
}

/// Where the movable items are drawn while they are not where the layout puts them.
#[derive(Default)]
pub struct Slide {
    /// Left edges at the last layout.
    laid: Vec<(Key, f32)>,
    /// How far off its place each one still is (px).
    off: Vec<(Key, Spring)>,
    /// The order changed: the next layout makes them glide.
    armed: bool,
    /// The item under the pointer and the left edge it is dragged to.
    pub drag: Option<(Key, f32)>,
}

impl Slide {
    /// The order is about to change.
    pub fn arm(&mut self) {
        self.armed = !crate::ui::appearance::reduce_motion();
    }

    /// The layout is done: `now` = every movable item's left edge.
    pub fn place(&mut self, now: Vec<(Key, f32)>) {
        if std::mem::take(&mut self.armed) {
            for &(k, x) in &now {
                let Some(was) = self.laid.iter().find(|l| l.0 == k).map(|l| l.1) else { continue };
                if was != x {
                    self.shift(k, was - x);
                }
            }
        }
        self.off.retain(|o| now.iter().any(|n| n.0 == o.0));
        self.laid = now;
    }

    fn shift(&mut self, k: Key, d: f32) {
        match self.off.iter_mut().find(|o| o.0 == k) {
            Some(o) => o.1.x += d,
            None => {
                let mut sp = Spring::at(d);
                sp.set(0.0);
                self.off.push((k, sp));
            }
        }
    }

    /// Left edge at the last layout.
    pub fn laid(&self, k: Key) -> Option<f32> {
        self.laid.iter().find(|l| l.0 == k).map(|l| l.1)
    }

    /// Where to draw the item whose place is `x`.
    pub fn at(&self, k: Key, x: f32) -> f32 {
        match self.drag {
            Some((d, to)) if d == k => to,
            _ => x + self.off.iter().find(|o| o.0 == k).map_or(0.0, |o| o.1.x),
        }
    }

    /// The drag is over: the item glides from the pointer into its place.
    pub fn drop_item(&mut self) {
        let Some((k, to)) = self.drag.take() else { return };
        self.off.retain(|o| o.0 != k);
        if let Some(x) = self.laid(k).filter(|_| !crate::ui::appearance::reduce_motion()) {
            self.shift(k, to - x);
        }
    }

    pub fn busy(&self) -> bool {
        !self.off.is_empty()
    }

    /// One step. true = something still moves.
    pub fn step(&mut self, dt: f32, s: f32) -> bool {
        let curve = crate::ui::motion::smooth(0.22);
        self.off.retain_mut(|o| o.1.step(curve, dt, 0.2 * s));
        self.busy()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(',').filter(|x| !x.is_empty()).map(str::to_string).collect()
    }

    #[test]
    fn unknown_missing_and_repeated_names() {
        use Item::*;
        assert_eq!(order(&[]), DEFAULT);
        assert_eq!(order(&v("spotlight,wifi,battery,input,focus")), [Search, Wifi, Battery, Input, Focus]);
        // What isn't named comes after what it follows by default.
        assert_eq!(order(&v("spotlight,wifi")), [Focus, Input, Battery, Search, Wifi]);
        assert_eq!(order(&v("wifi,battery")), [Focus, Input, Wifi, Search, Battery]);
        assert_eq!(order(&v(" WiFi ,bluetooth,wifi,battery")), [Focus, Input, Wifi, Search, Battery]);
    }

    #[test]
    fn names_round_trip_and_keep_what_is_not_known() {
        let o = order(&v("wifi,battery"));
        assert_eq!(order(&names(&o, &[])), o);
        let n = names(&o, &v("volume,wifi,battery"));
        assert_eq!(n.last().map(String::as_str), Some("volume"));
        assert_eq!(order(&n), o);
    }

    #[test]
    fn an_item_moves_past_the_middles_it_crossed() {
        use Item::*;
        // Battery, Wi-Fi and Spotlight show; Focus and Input don't.
        let m = [(Battery, 20.0), (Wifi, 60.0), (Search, 90.0)];
        assert_eq!(moved(&DEFAULT, Search, 91.0, &m), DEFAULT);
        assert_eq!(moved(&DEFAULT, Search, 50.0, &m), [Focus, Input, Battery, Search, Wifi]);
        assert_eq!(moved(&DEFAULT, Search, 5.0, &m), [Focus, Input, Search, Battery, Wifi]);
        assert_eq!(moved(&DEFAULT, Battery, 500.0, &m), [Focus, Input, Wifi, Search, Battery]);
        // Alone on the bar: nothing to pass.
        assert_eq!(moved(&[1, 2], 2, 5.0, &[(2, 9.0)]), [1, 2]);
        assert_eq!(moved(&[1, 2, 3], 3, 5.0, &[(1, 9.0), (2, 19.0), (3, 29.0)]), [3, 1, 2]);
    }

    #[test]
    fn tray_icons_keep_the_places_of_apps_that_are_closed() {
        // `b` isn't running; `d` shows because Windows shows it.
        assert_eq!(pins(&v("a,b,c"), &v("c,d,a")), v("c,b,d,a"));
        assert_eq!(pins(&[], &v("x,y,x")), v("x,y"));
        assert_eq!(pins(&v("a,b"), &v("b,a")), v("b,a"));
    }

    #[test]
    fn the_dragged_item_follows_the_pointer_then_glides_home() {
        let (a, b) = (Key::Item(Item::Wifi), Key::Item(Item::Search));
        let mut s = Slide::default();
        s.place(vec![(a, 0.0), (b, 30.0)]);
        assert!(!s.busy());
        s.drag = Some((b, 12.0));
        assert_eq!((s.at(a, 0.0), s.at(b, 30.0)), (0.0, 12.0));
        // (As `arm` does with motion on.)
        s.armed = true;
        s.place(vec![(b, 0.0), (a, 30.0)]);
        assert_eq!(s.at(a, 30.0), 0.0, "starts where it was");
        while s.step(1.0 / 60.0, 1.0) {}
        assert_eq!((s.at(a, 30.0), s.at(b, 0.0)), (30.0, 12.0));
    }
}
