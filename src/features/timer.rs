//! The timer: one countdown, started from the menu bar's live capsule, the clock's menu,
//! Spotlight ("timer 10 min") or `aroot --timer 10m`.
//!
//! It is only an end time: nothing runs while it counts. The app sets one-shot timers for the
//! end and, while the capsule shows, for the next change of its text (`next_change`). The end is
//! kept as wall-clock time in `timer.txt`, so a restart (or sleep) loses nothing.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The longest timer (a day) and the shortest.
pub const MAX_MS: u64 = 24 * 3600 * 1000;
pub const MIN_MS: u64 = 1000;
/// From here on the text counts seconds.
const LAST_MS: u64 = 60_000;

/// Minutes offered in the menus.
pub const PRESETS: [u32; 8] = [1, 3, 5, 10, 15, 25, 45, 60];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timer {
    pub total: u64,
    state: State,
}

/// Times in milliseconds; `Until` since 1970.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Until(u64),
    /// Paused with this much left.
    Left(u64),
}

/// Milliseconds since 1970.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Timer {
    pub fn start(ms: u64, now: u64) -> Timer {
        let total = ms.clamp(MIN_MS, MAX_MS);
        Timer { total, state: State::Until(now + total) }
    }

    pub fn left(&self, now: u64) -> u64 {
        match self.state {
            // (The PC's clock was set back: never more than the whole timer.)
            State::Until(end) => end.saturating_sub(now).min(self.total),
            State::Left(ms) => ms,
        }
    }

    pub fn paused(&self) -> bool {
        matches!(self.state, State::Left(_))
    }

    /// When it ends (ms since 1970); None = paused.
    pub fn end(&self) -> Option<u64> {
        match self.state {
            State::Until(end) => Some(end),
            State::Left(_) => None,
        }
    }

    pub fn done(&self, now: u64) -> bool {
        !self.paused() && self.left(now) == 0
    }

    pub fn toggle(&mut self, now: u64) {
        self.state = match self.state {
            State::Until(_) => State::Left(self.left(now).max(1)),
            State::Left(ms) => State::Until(now + ms),
        };
    }

    /// More time; the ring starts from the new whole when it would pass full.
    pub fn add(&mut self, ms: u64, now: u64) {
        let left = (self.left(now) + ms).min(MAX_MS);
        self.total = self.total.max(left);
        self.state = if self.paused() { State::Left(left) } else { State::Until(now + left) };
    }

    /// Milliseconds until its text reads differently: the next whole minute, in the last minute
    /// the next second. None = paused or over.
    pub fn next_change(&self, now: u64) -> Option<u64> {
        let left = self.left(now);
        if self.paused() || left == 0 {
            return None;
        }
        let step = if left > LAST_MS { 60_000 } else { 1000 };
        // The text rounds up: it changes right at a whole step.
        Some(match left % step {
            0 => step,
            r => r,
        })
    }

    /// What `timer.txt` holds.
    fn render(&self) -> String {
        match self.state {
            State::Until(t) => format!("total={}\nuntil={t}\n", self.total),
            State::Left(t) => format!("total={}\nleft={t}\n", self.total),
        }
    }

    fn parse(text: &str) -> Option<Timer> {
        let num = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim().parse::<u64>().ok());
        let total = num("total=").filter(|t| (MIN_MS..=MAX_MS).contains(t))?;
        let state = match (num("until="), num("left=")) {
            (Some(t), None) => State::Until(t),
            (None, Some(t)) => State::Left(t.clamp(1, total)),
            _ => return None,
        };
        Some(Timer { total, state })
    }
}

/// "24 min", "1 h 5 min", in the last minute "0:42". Paused: to the second, "3:42".
pub fn text(left: u64, paused: bool) -> String {
    if !paused && left > LAST_MS {
        let min = left.div_ceil(60_000);
        return match (min / 60, min % 60) {
            (0, m) => format!("{m} min"),
            (h, 0) => format!("{h} h"),
            (h, m) => format!("{h} h {m} min"),
        };
    }
    let secs = left.div_ceil(1000);
    match secs / 3600 {
        0 => format!("{}:{:02}", secs / 60, secs % 60),
        h => format!("{h}:{:02}:{:02}", secs / 60 % 60, secs % 60),
    }
}

/// The time of day at `ms` (since 1970), in the user's own format.
pub fn clock(ms: u64) -> String {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME: 100 ns steps since 1601.
    let t = ms.saturating_mul(10_000).saturating_add(116_444_736_000_000_000);
    let (mut utc, mut local, mut out) = (SYSTEMTIME::default(), SYSTEMTIME::default(), [0u16; 32]);
    unsafe {
        let _ = FileTimeToSystemTime(&FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut local);
        GetTimeFormatEx(windows::core::PCWSTR::null(), TIME_NOSECONDS, Some(&local), windows::core::PCWSTR::null(), Some(&mut out));
    }
    let n = out.iter().position(|c| *c == 0).unwrap_or(out.len());
    String::from_utf16_lossy(&out[..n])
}

/// A whole duration in words: "10 minutes", "1 hour 30 minutes", "90 seconds" as "1 minute 30 seconds".
pub fn words(ms: u64) -> String {
    let secs = ms.div_ceil(1000);
    let part = |n: u64, unit: &str| (n > 0).then(|| format!("{n} {unit}{}", if n == 1 { "" } else { "s" }));
    let v: Vec<String> = [part(secs / 3600, "hour"), part(secs / 60 % 60, "minute"), part(secs % 60, "second")].into_iter().flatten().collect();
    v.join(" ")
}

/// A duration as people type it: "10", "10m", "10 min", "1h 30m", "1.5 h", "90s", "1:30"
/// (minutes:seconds), "1:05:00". A bare number is minutes. None = not one, or out of range.
pub fn parse(text: &str) -> Option<u64> {
    let t = text.trim().to_lowercase().replace(',', ".");
    let ms = if t.contains(':') { colons(&t)? } else { units(&t)? };
    (MIN_MS..=MAX_MS).contains(&ms).then_some(ms)
}

fn colons(t: &str) -> Option<u64> {
    let parts: Vec<&str> = t.split(':').collect();
    if !(2..=3).contains(&parts.len()) || parts.iter().any(|p| p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    // Below the first part everything counts to 59.
    let n: Vec<u64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
    if n[1..].iter().any(|&x| x > 59) {
        return None;
    }
    Some(n.iter().fold(0, |a, x| a * 60 + x) * 1000)
}

fn units(t: &str) -> Option<u64> {
    let mut rest = t.trim_start();
    let (mut sum, mut last) = (0.0f64, f64::MAX);
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let n: f64 = rest[..end].parse().ok().filter(|n: &f64| n.is_finite())?;
        rest = rest[end..].trim_start();
        let end = rest.find(|c: char| !c.is_alphabetic()).unwrap_or(rest.len());
        let unit = match &rest[..end] {
            "h" | "hr" | "hrs" | "hour" | "hours" | "jam" => 3_600_000.0,
            "m" | "min" | "mins" | "minute" | "minutes" | "menit" => 60_000.0,
            "s" | "sec" | "secs" | "second" | "seconds" | "detik" => 1000.0,
            // Minutes, only when it stands alone.
            "" if last == f64::MAX && rest.is_empty() => 60_000.0,
            _ => return None,
        };
        // Hours before minutes before seconds, each once.
        if unit >= last {
            return None;
        }
        last = unit;
        sum += n * unit;
        rest = rest[end..].trim_start();
    }
    Some(sum.round() as u64)
}

/// The duration of a Spotlight phrase: "timer 10 min", "10 min timer", "set a timer for 5 minutes".
pub fn phrase(q: &str) -> Option<u64> {
    let q = q.trim().to_lowercase();
    let mut said = false;
    let left: Vec<&str> = q
        .split_whitespace()
        .filter(|w| {
            let timer = *w == "timer";
            said |= timer;
            !timer && !matches!(*w, "set" | "start" | "a" | "an" | "for" | "new")
        })
        .collect();
    said.then(|| parse(&left.join(" "))).flatten()
}

// ---------------------------------------------------------------- kept over a restart

fn file() -> PathBuf {
    crate::config::dir().join("timer.txt")
}

/// The timer a former session left (it may be over by now).
pub fn load() -> Option<Timer> {
    Timer::parse(&std::fs::read_to_string(file()).ok()?)
}

/// Keep `t`, or forget it (None).
pub fn save(t: Option<&Timer>) {
    let done = match t {
        Some(t) => crate::config::write_atomic(&file(), t.render().as_bytes()),
        None => match std::fs::remove_file(file()) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => r,
        },
    };
    if let Err(e) = done {
        crate::util::log(&format!("timer: not saved: {e}"));
    }
}

// ---------------------------------------------------------------- the sound at its end

/// Our own chime (three soft bell notes, twice) through Windows' sound output, on a short
/// thread: opening the output can take a moment.
pub fn chime() {
    use windows::core::PCWSTR;
    use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    let run = std::thread::Builder::new().name("aroot-chime".into()).spawn(|| {
        let wav = chime_wav();
        unsafe {
            // (SND_SYNC: the samples live until it has played.)
            let _ = PlaySoundW(PCWSTR(wav.as_ptr() as *const u16), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT);
        }
    });
    if let Err(e) = run {
        crate::util::log(&format!("timer: no sound: {e}"));
    }
}

/// The chime as a 16-bit mono WAV.
fn chime_wav() -> Vec<u8> {
    const RATE: u32 = 22_050;
    // (start in seconds, pitch): E6, G#6, B6, and once more.
    let notes = [(0.0, 1318.5), (0.16, 1661.2), (0.32, 1975.5), (1.1, 1318.5), (1.26, 1661.2), (1.42, 1975.5)];
    let n = (RATE as f64 * 2.9) as usize;
    let mut mix = vec![0f64; n];
    for (at, f) in notes {
        let from = (at * RATE as f64) as usize;
        for (k, m) in mix[from..].iter_mut().enumerate() {
            let t = k as f64 / RATE as f64;
            // A struck bar: a soft attack, the overtone gone sooner than the note.
            let attack = (t / 0.004).min(1.0);
            let w = std::f64::consts::TAU * f * t;
            *m += attack * (w.sin() * (-t * 4.2).exp() + 0.22 * (w * 2.76).sin() * (-t * 14.0).exp());
        }
    }
    // The tail reaches silence at the end of the file.
    let fade = RATE as usize / 5;
    let mut out = Vec::with_capacity(44 + n * 2);
    let bytes = (n * 2) as u32;
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&bytes.to_le_bytes());
    for (k, m) in mix.iter().enumerate() {
        let tail = ((n - k) as f64 / fade as f64).min(1.0);
        out.extend_from_slice(&(((m * tail * 0.30).clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    #[test]
    fn the_end_as_a_time_of_day() {
        // A minute later reads differently, a day later the same (any time zone, 12 or 24 hours).
        let t = 1_770_000_000_000;
        assert!(!clock(t).is_empty() && clock(t) != clock(t + MIN));
        assert_eq!(clock(t), clock(t + 24 * 60 * MIN));
        // (Whatever `timer.txt` says: no overflow.)
        let _ = clock(u64::MAX);
    }

    #[test]
    fn durations_as_typed() {
        for (t, want) in [
            ("10", 10 * MIN),
            ("10m", 10 * MIN),
            (" 10 Min ", 10 * MIN),
            ("1h 30m", 90 * MIN),
            ("1h30m", 90 * MIN),
            ("1.5 h", 90 * MIN),
            ("1,5 jam", 90 * MIN),
            ("90s", 90_000),
            ("2 min 5 sec", 125_000),
            ("1:30", 90_000),
            ("90:00", 90 * MIN),
            ("1:05:00", 65 * MIN),
            ("24h", MAX_MS),
        ] {
            assert_eq!(parse(t), Some(want), "{t}");
        }
        for t in ["", " ", "m", "0", "0m", "25h", "1e9", "-5", "10 min 5", "5s 10m", "10m 10m", "10 apples", "1:75", "1:", ":30", "1:2:3:4", "9999999999999999999999", "1..5", "inf", "nan"] {
            assert_eq!(parse(t), None, "{t:?}");
        }
    }

    #[test]
    fn spotlight_phrases() {
        for q in ["timer 10 min", "10 min timer", "Timer 10m", "set a timer for 10 minutes", "start timer 10"] {
            assert_eq!(phrase(q), Some(10 * MIN), "{q}");
        }
        // An ordinary search, or not a duration yet.
        for q in ["10 min", "timer", "timer app", "egg timer 5 kg", "timers 10", ""] {
            assert_eq!(phrase(q), None, "{q}");
        }
    }

    #[test]
    fn the_text_and_its_next_change_agree() {
        assert_eq!(text(10 * MIN, false), "10 min");
        assert_eq!(text(10 * MIN - 1, false), "10 min");
        assert_eq!(text(9 * MIN, false), "9 min");
        assert_eq!(text(65 * MIN, false), "1 h 5 min");
        assert_eq!(text(120 * MIN, false), "2 h");
        assert_eq!(text(60_001, false), "2 min");
        assert_eq!(text(60_000, false), "1:00");
        assert_eq!(text(59_001, false), "1:00");
        assert_eq!(text(500, false), "0:01");
        assert_eq!(text(222_000, true), "3:42");
        assert_eq!(text(3_723_000, true), "1:02:03");
        // From change to change the text differs, and in between it doesn't: 10 minutes take
        // 9 minute steps and 60 second steps.
        let t = Timer::start(10 * MIN, 5000);
        let (mut at, mut steps) = (5000, 0);
        while let Some(ms) = t.next_change(at) {
            assert_eq!(text(t.left(at), false), text(t.left(at + ms - 1), false), "left {}", t.left(at));
            let next = text(t.left(at + ms), false);
            assert!(next != text(t.left(at), false) || t.done(at + ms), "{next}");
            at += ms;
            steps += 1;
        }
        assert_eq!((at, steps), (5000 + 10 * MIN, 9 + 60));
        assert!(t.done(at));
    }

    #[test]
    fn pause_resume_and_more_time() {
        let mut t = Timer::start(5 * MIN, 0);
        t.toggle(MIN);
        assert!(t.paused() && t.end().is_none() && t.next_change(0).is_none());
        assert_eq!(t.left(99 * MIN), 4 * MIN);
        assert!(!t.done(99 * MIN));
        t.toggle(100 * MIN);
        assert_eq!((t.left(100 * MIN), t.end()), (4 * MIN, Some(104 * MIN)));
        t.add(5 * MIN, 100 * MIN);
        assert_eq!((t.left(100 * MIN), t.total), (9 * MIN, 9 * MIN));
        t.add(MAX_MS, 100 * MIN);
        assert_eq!(t.left(100 * MIN), MAX_MS);
        // The PC's clock went back an hour: never more than the whole.
        let t = Timer::start(5 * MIN, 100 * MIN);
        assert_eq!(t.left(40 * MIN), 5 * MIN);
    }

    #[test]
    fn kept_in_a_file() {
        let mut t = Timer::start(7 * MIN, 1000);
        assert_eq!(Timer::parse(&t.render()), Some(t));
        t.toggle(2 * MIN);
        assert_eq!(Timer::parse(&t.render()), Some(t));
        for bad in ["", "total=60000", "until=5", "total=0\nuntil=5", "total=60000\nuntil=5\nleft=5", "total=x\nuntil=5", "total=99999999999\nleft=1"] {
            assert_eq!(Timer::parse(bad), None, "{bad:?}");
        }
        assert_eq!(Timer::parse("total=60000\nleft=999999").map(|t| t.left(0)), Some(60_000));
    }

    #[test]
    fn words_for_a_duration() {
        assert_eq!(words(10 * MIN), "10 minutes");
        assert_eq!(words(MIN), "1 minute");
        assert_eq!(words(90 * MIN), "1 hour 30 minutes");
        assert_eq!(words(90_000), "1 minute 30 seconds");
    }

    #[test]
    fn the_chime_is_a_wav_that_does_not_clip() {
        let w = chime_wav();
        assert_eq!((&w[..4], &w[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        let len = u32::from_le_bytes([w[40], w[41], w[42], w[43]]) as usize;
        assert_eq!(w.len(), 44 + len);
        let s: Vec<i16> = w[44..].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect();
        let top = s.iter().map(|x| x.unsigned_abs()).max().unwrap();
        assert!((8000..32000).contains(&top), "peak {top}");
        assert!(s.last().unwrap().abs() < 200 && s[0] == 0);
    }
}
