//! Late results and lists that are sorted again under the user.
//!
//! Two mistakes are easy to make in a list that a worker fills: acting on rows that belong to an
//! older question, and keeping "row 3" while another item has moved into row 3. The types here
//! make both explicit:
//!  - [`Generation`] numbers the questions; an answer is taken only for the newest one, and
//!    `settled` says whether the rows on screen are its answer.
//!  - [`Waiting`] holds what the user asked for before that answer was in.
//!  - [`Keyed`] is a row remembered by what it is, not by where it was.

use std::time::{Duration, Instant};

/// Something asked for longer ago than this is no longer what the user expects to happen.
pub const WAIT_MAX: Duration = Duration::from_secs(1);

/// Whether an answer is the first for its question or a fuller one for the same question.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrival {
    First,
    Again,
}

/// Numbers the questions put to a worker, and knows which one the content on screen answers.
#[derive(Default, Debug)]
pub struct Generation {
    asked: u64,
    shown: u64,
}

impl Generation {
    /// A new question: its number. Answers to older ones are late from now on.
    pub fn next(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    pub fn current(&self) -> u64 {
        self.asked
    }

    /// An answer to question `gen` came in; None = late, nobody wants it any more.
    pub fn accept(&mut self, gen: u64) -> Option<Arrival> {
        if gen != self.asked {
            return None;
        }
        let first = self.shown != gen;
        self.shown = gen;
        Some(if first { Arrival::First } else { Arrival::Again })
    }

    /// The question was answered on the spot (an empty field has no results to wait for).
    pub fn settle(&mut self) {
        self.shown = self.asked;
    }

    /// The content on screen answers the newest question.
    pub fn settled(&self) -> bool {
        self.shown == self.asked
    }
}

/// What the user asked for (a key press) while the answer it applies to was still coming.
#[derive(Debug)]
pub struct Waiting<T>(Option<(u64, T, Instant)>);

impl<T> Default for Waiting<T> {
    fn default() -> Self {
        Waiting(None)
    }
}

impl<T> Waiting<T> {
    /// Do `what` once question `gen` is answered (the last one asked for counts).
    pub fn ask(&mut self, gen: u64, what: T, now: Instant) {
        self.0 = Some((gen, what, now));
    }

    /// The user went on to something else.
    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// Question `gen` is answered: what waited for it. Nothing when it waited for another one or
    /// for too long.
    pub fn take(&mut self, gen: u64, now: Instant) -> Option<T> {
        let (g, what, since) = self.0.take()?;
        (g == gen && now.saturating_duration_since(since) <= WAIT_MAX).then_some(what)
    }
}

/// A row remembered by its key, with where it was last (found first there).
#[derive(Clone, Debug)]
pub struct Keyed<K> {
    pub key: K,
    at: usize,
}

impl<K> Keyed<K> {
    pub fn new(at: usize, key: K) -> Keyed<K> {
        Keyed { key, at }
    }

    /// Where the row is now among `n` rows (`is(i, key)`: row `i` has that key); None = gone.
    pub fn find(&self, n: usize, is: impl Fn(usize, &K) -> bool) -> Option<usize> {
        if self.at < n && is(self.at, &self.key) {
            return Some(self.at);
        }
        (0..n).find(|&i| is(i, &self.key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_answers_are_dropped() {
        let mut g = Generation::default();
        assert!(g.settled(), "nothing asked yet");
        let a = g.next();
        let b = g.next();
        assert!(!g.settled());
        assert_eq!(g.accept(a), None, "the older answer comes after the newer question");
        assert!(!g.settled());
        assert_eq!(g.accept(b), Some(Arrival::First));
        assert!(g.settled());
        assert_eq!(g.accept(b), Some(Arrival::Again), "the slow part of the same answer");
        let c = g.next();
        assert_eq!(g.accept(b), None, "the slow part of the last answer");
        g.settle();
        assert!(g.settled());
        assert_eq!(g.current(), c);
    }

    #[test]
    fn a_key_waits_for_its_own_answer_only() {
        let t = Instant::now();
        let mut w = Waiting::default();
        w.ask(1, "open", t);
        assert_eq!(w.take(2, t), None, "typed on: another question");
        assert_eq!(w.take(1, t), None, "and it is forgotten");
        w.ask(3, "open", t);
        w.ask(3, "close", t);
        assert_eq!(w.take(3, t), Some("close"));
        assert_eq!(w.take(3, t), None, "once");
        w.ask(4, "open", t);
        w.clear();
        assert_eq!(w.take(4, t), None);
        w.ask(5, "open", t);
        assert_eq!(w.take(5, t + WAIT_MAX + Duration::from_millis(1)), None, "too late to surprise anybody");
        w.ask(6, "open", t);
        assert_eq!(w.take(6, t + WAIT_MAX), Some("open"));
    }

    #[test]
    fn a_selection_follows_its_row() {
        let sel = Keyed::new(1, "b");
        let find = |rows: &[&str]| sel.find(rows.len(), |i, k| rows[i] == *k);
        assert_eq!(find(&["a", "b", "c"]), Some(1));
        assert_eq!(find(&["c", "x", "a", "b"]), Some(3), "sorted again");
        assert_eq!(find(&["b"]), Some(0), "shorter than where it was");
        assert_eq!(find(&["a", "c"]), None, "gone: never the row that took its place");
        assert_eq!(find(&[]), None);
    }
}
