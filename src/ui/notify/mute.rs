//! Apps muted for an hour (a banner's or a card's "Mute 1 Hour"): their notifications go into the
//! list without a banner until then. Aroot only (Windows' own settings stay as they are); kept in
//! `notify-muted.txt`, so a restart within the hour doesn't end it. No timer: the hour is
//! compared when a notification comes in and when the Notification Center opens.

use std::time::{SystemTime, UNIX_EPOCH};

/// How long "Mute 1 Hour" lasts (s).
const FOR_S: u64 = 3600;
/// The clock may be set back a little (Windows' time sync) without ending a mute (s).
const SLACK_S: u64 = 120;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mute {
    /// The app's group (`Note::group`) and its name.
    pub key: String,
    pub app: String,
    /// Seconds since 1970.
    pub until: u64,
}

/// A muted app as the Notification Center shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct MuteView {
    pub key: String,
    pub app: String,
    /// The local time it ends ("15:04").
    pub until: String,
}

pub(super) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Mute `key` for an hour from `now` (muted already: the hour starts again).
pub(super) fn add(list: &mut Vec<Mute>, key: &str, app: &str, now: u64) {
    list.retain(|m| m.key != key);
    list.push(Mute { key: key.into(), app: app.into(), until: now + FOR_S });
}

/// Is `key` muted at `now`? An end further away than a mute lasts can't be right (the clock was
/// set back): it doesn't count.
pub(super) fn is_on(list: &[Mute], key: &str, now: u64) -> bool {
    list.iter().any(|m| m.key == key && live(m, now))
}

pub(super) fn live(m: &Mute, now: u64) -> bool {
    m.until > now && m.until <= now + FOR_S + SLACK_S
}

/// One line per app: end, group, name (tabs between them).
pub(super) fn render(list: &[Mute]) -> String {
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    list.iter().map(|m| format!("{}\t{}\t{}\n", m.until, clean(&m.key), clean(&m.app))).collect()
}

pub(super) fn parse(text: &str, now: u64) -> Vec<Mute> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            let m = Mute { until: f.next()?.parse().ok()?, key: f.next()?.into(), app: f.next()?.into() };
            (!m.key.is_empty() && live(&m, now)).then_some(m)
        })
        .collect()
}

pub(super) fn file() -> std::path::PathBuf {
    crate::config::dir().join("notify-muted.txt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mute_lasts_an_hour() {
        let mut v = Vec::new();
        add(&mut v, "a", "App", 1000);
        assert!(is_on(&v, "a", 1000) && is_on(&v, "a", 1000 + FOR_S - 1));
        assert!(!is_on(&v, "a", 1000 + FOR_S) && !is_on(&v, "b", 1000));
        // The clock set back a day: not muted for a day and an hour.
        assert!(!is_on(&v, "a", 10));
        // Set back a second by the time sync: still muted.
        assert!(is_on(&v, "a", 999));
        // Again: from now, and still one entry.
        add(&mut v, "a", "App", 2000);
        assert_eq!(v.len(), 1);
        assert!(is_on(&v, "a", 1000 + FOR_S + 10));
    }

    #[test]
    fn mutes_survive_a_restart() {
        let mut v = Vec::new();
        add(&mut v, "toast:some.app!main", "Some\tApp", 1000);
        add(&mut v, "backup", "Backup", 500);
        let back = parse(&render(&v), 1200);
        assert_eq!(back.len(), 2);
        assert_eq!((back[0].key.as_str(), back[0].app.as_str(), back[0].until), ("toast:some.app!main", "Some App", 1000 + FOR_S));
        // Over by now, and lines that aren't ours.
        assert_eq!(parse(&render(&v), 500 + FOR_S).len(), 1);
        assert!(parse("x\ty\n\n99999\n5000\t\tNo key\n", 4000).is_empty());
    }
}
