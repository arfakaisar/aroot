//! "Check for Updates" (ADR-031): asks GitHub which release is the latest, only after a click.
//!
//! One HTTPS GET to `api.github.com` (`system/http.rs`), on a worker, with the user agent "Aroot"
//! and nothing about the user or the PC in it. No cookies, no sign-in, no redirects, a few
//! seconds at most and a limited size. Nothing is downloaded or replaced: the answer is only a
//! version number, and the page the button opens is a fixed address, never one from the answer.
//! Nothing here runs by itself, and nothing is sent while a game runs.

use std::sync::Mutex;

use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::system::{http, json};
use crate::util::log;

/// This Aroot's version (Cargo.toml).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The page with the latest release, for the browser.
pub const RELEASE_PAGE: &str = "https://github.com/arfakaisar/aroot/releases/latest";

const HOST: &str = "api.github.com";
const PATH: &str = "/repos/arfakaisar/aroot/releases/latest";
const HEADERS: &str = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
/// The answer carries the release notes; GitHub allows 125,000 characters of them.
const MAX_BYTES: usize = 1024 * 1024;

// ---------------------------------------------------------------- versions

/// A release number: `1.2.3`, with or without a leading `v`. A pre-release (`1.2.3-beta.1`)
/// comes before its release; which one it is doesn't matter here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    n: [u32; 3],
    /// Not a pre-release (ordered last: 1.2.0-beta < 1.2.0).
    released: bool,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.strip_prefix('v').unwrap_or(s);
        // Build metadata says nothing about the order.
        let (s, build) = s.split_once('+').map_or((s, None), |(a, b)| (a, Some(b)));
        let (core, pre) = s.split_once('-').map_or((s, None), |(a, b)| (a, Some(b)));
        let label = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        if ![build, pre].into_iter().flatten().all(label) {
            return None;
        }
        let mut n = [0u32; 3];
        let mut parts = core.split('.');
        for v in &mut n {
            let p = parts.next()?;
            if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
                return None;
            }
            *v = p.parse().ok()?;
        }
        parts.next().is_none().then_some(Version { n, released: pre.is_none() })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.n[0], self.n[1], self.n[2])
    }
}

// ---------------------------------------------------------------- the answer

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    UpToDate,
    Available(Version),
    Failed(Why),
}

/// Why there is no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// No connection, or not a trusted one.
    Network,
    /// GitHub answers no more questions from this address for a while.
    Busy,
    /// An answer that isn't a release.
    Answer,
    /// A game runs: nothing is sent.
    Game,
}

/// The release in GitHub's answer: a published one with a plain version as its tag.
fn read_answer(body: &[u8]) -> Option<Version> {
    let v = json::parse(std::str::from_utf8(body).ok()?).ok()?;
    if v.get("draft")?.bool()? || v.get("prerelease")?.bool()? {
        return None;
    }
    Version::parse(v.get("tag_name")?.str()?).filter(|v| v.released)
}

/// What GitHub's answer means for an Aroot of version `current`.
fn outcome(status: u32, body: &[u8], current: &str) -> Outcome {
    match status {
        200 => match (read_answer(body), Version::parse(current)) {
            (Some(latest), Some(me)) if latest > me => Outcome::Available(latest),
            (Some(_), Some(_)) => Outcome::UpToDate,
            _ => Outcome::Failed(Why::Answer),
        },
        403 | 429 => Outcome::Failed(Why::Busy),
        _ => Outcome::Failed(Why::Answer),
    }
}

// ---------------------------------------------------------------- the request

/// Ask GitHub now (blocks; only on a worker).
pub fn ask() -> Outcome {
    let (status, body) = match http::get_with(HOST, PATH, HEADERS, MAX_BYTES) {
        Ok(body) => (200, body),
        Err(http::Error::Status(status)) => (status, Vec::new()),
        Err(e) => {
            log(&format!("update check: {e}"));
            return Outcome::Failed(match e {
                http::Error::Game => Why::Game,
                http::Error::TooBig => Why::Answer,
                _ => Why::Network,
            });
        }
    };
    let o = outcome(status, &body, VERSION);
    if let Outcome::Failed(_) = o {
        log(&format!("update check: unusable answer (HTTP {status}, {} bytes)", body.len()));
    }
    o
}

// ---------------------------------------------------------------- one check at a time

/// The check under way, the window that wants its answer, and the answer until it is taken.
struct Check {
    running: bool,
    /// (window, message)
    tell: (isize, u32),
    answer: Option<Outcome>,
}

static CHECK: Mutex<Check> = Mutex::new(Check { running: false, tell: (0, 0), answer: None });

/// The user asked: check on a worker and post `msg` to `hwnd` when the answer is in (`take`).
/// While a check runs, no second request goes out: its answer goes to the window that asked last.
pub fn check(hwnd: HWND, msg: u32) {
    {
        let mut c = CHECK.lock().unwrap_or_else(|e| e.into_inner());
        c.tell = (hwnd.0 as isize, msg);
        c.answer = None;
        if c.running {
            return;
        }
        c.running = true;
    }
    let started = std::thread::Builder::new().name("aroot-update".into()).spawn(|| done(ask()));
    if let Err(e) = started {
        log(&format!("update check: no thread ({e})"));
        done(Outcome::Failed(Why::Answer));
    }
}

fn done(o: Outcome) {
    let (hwnd, msg) = {
        let mut c = CHECK.lock().unwrap_or_else(|e| e.into_inner());
        c.running = false;
        c.answer = Some(o);
        c.tell
    };
    // The window may be gone (closed, game mode): the answer then waits for nobody and the next
    // check drops it.
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

/// The answer, once.
pub fn take() -> Option<Outcome> {
    CHECK.lock().unwrap_or_else(|e| e.into_inner()).answer.take()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s}"))
    }

    #[test]
    fn versions_are_read_strictly() {
        assert_eq!(v("v1.10.0").to_string(), "1.10.0");
        assert_eq!(v("1.2.3-beta.1").to_string(), "1.2.3");
        assert_eq!(v("1.2.3+build.5"), v("1.2.3"));
        for bad in ["", "v", "1", "1.2", "1.2.3.4", "1.2.x", "1..3", "01.2.3", "1.2.3-", "1.2.3+", "1.2.3-a b", " 1.2.3", "V1.2.3", "vv1.2.3", "1.2.-3", "1.2.3/../x", "1.2.1234567", "１.2.3"] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
        // Cargo.toml's own, or every check would fail.
        assert!(Version::parse(VERSION).is_some());
    }

    #[test]
    fn versions_compare_by_number() {
        let sorted = ["0.9.9", "1.0.0-rc.1", "1.0.0", "1.0.1", "1.1.0", "1.9.0", "1.10.0", "2.0.0-alpha", "2.0.0"];
        for w in sorted.windows(2) {
            assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
        }
    }

    fn answer(tag: &str, draft: bool, pre: bool) -> Vec<u8> {
        format!(r#"{{"html_url":"https://example.com/","tag_name":"{tag}","draft":{draft},"prerelease":{pre},"assets":[],"body":"New\r\n- \"x\""}}"#).into_bytes()
    }

    #[test]
    fn answers() {
        let ask = |b: &[u8], me: &str| outcome(200, b, me);
        assert_eq!(ask(&answer("v1.2.0", false, false), "1.1.0"), Outcome::Available(v("1.2.0")));
        assert_eq!(ask(&answer("v1.1.0", false, false), "1.1.0"), Outcome::UpToDate);
        // A build from source may be ahead of the last release.
        assert_eq!(ask(&answer("v1.1.0", false, false), "1.2.0"), Outcome::UpToDate);
        assert_eq!(ask(&answer("v1.2.0", false, false), "1.2.0-beta"), Outcome::Available(v("1.2.0")));
        let bad = Outcome::Failed(Why::Answer);
        for b in [answer("v1.2.0", true, false), answer("v1.2.0", false, true), answer("v1.2.0-rc.1", false, false), answer("nightly", false, false)] {
            assert_eq!(ask(&b, "1.1.0"), bad);
        }
        for b in [&b""[..], b"<html>", b"[]", b"{}", b"{\"tag_name\":\"v9.0.0\"}", b"{\"tag_name\":9,\"draft\":false,\"prerelease\":false}", b"\xff\xfe"] {
            assert_eq!(ask(b, "1.1.0"), bad);
        }
        // Cut off in the middle.
        let whole = answer("v1.2.0", false, false);
        assert_eq!(ask(&whole[..whole.len() - 1], "1.1.0"), bad);
    }

    #[test]
    fn other_statuses_are_no_answer() {
        let b = answer("v9.0.0", false, false);
        assert_eq!(outcome(403, &b, "1.1.0"), Outcome::Failed(Why::Busy));
        assert_eq!(outcome(429, &b, "1.1.0"), Outcome::Failed(Why::Busy));
        for s in [0, 204, 301, 404, 500, 503] {
            assert_eq!(outcome(s, &b, "1.1.0"), Outcome::Failed(Why::Answer));
        }
    }
}
