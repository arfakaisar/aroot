//! Quick Capture: a hotkey (default Ctrl+Alt+Space, `RegisterHotKey`, not a hook) opens a small
//! field (`ui::capture`); Enter puts `- [ ] text` into the target note. A prefix picks the target
//! ("k idea" -> the target with prefix k); otherwise the first one. Here: the shortcut, the
//! targets, and writing on a worker (`note`), so a note on a slow drive never holds up the UI.
//! The shortcut is given back during game mode and while a game is in front, so it can never take
//! keys from a game.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::settings::{CaptureTarget, Settings};

mod note;

const HOTKEY_ID: i32 = 0xA0C1;

#[derive(Default)]
struct State {
    targets: Vec<CaptureTarget>,
    hotkey: Option<(HOT_KEY_MODIFIERS, u32)>,
    registered: Option<HWND>,
    /// The window that gets the shortcut.
    win: HWND,
    /// Given back while a game is in front (`hold_hotkey`).
    held: bool,
    /// Another app has the shortcut (logged once).
    taken: bool,
}

thread_local! {
    static ST: RefCell<State> = RefCell::new(State::default());
}

pub(crate) fn parse_hotkey(s: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk = None;
    for part in s.split('+').map(|p| p.trim().to_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "space" => vk = Some(VK_SPACE.0 as u32),
            "enter" => vk = Some(VK_RETURN.0 as u32),
            "tab" => vk = Some(VK_TAB.0 as u32),
            "up" => vk = Some(VK_UP.0 as u32),
            "down" => vk = Some(VK_DOWN.0 as u32),
            "left" => vk = Some(VK_LEFT.0 as u32),
            "right" => vk = Some(VK_RIGHT.0 as u32),
            k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => vk = Some(k.to_ascii_uppercase().as_bytes()[0] as u32),
            k if k.starts_with('f') && k[1..].parse::<u32>().is_ok_and(|n| (1..=24).contains(&n)) => {
                vk = Some(VK_F1.0 as u32 + k[1..].parse::<u32>().unwrap() - 1)
            }
            _ => return None,
        }
    }
    // A bare key would steal normal typing: require a modifier.
    (mods.0 != 0).then_some(())?;
    vk.map(|v| (mods, v))
}

pub fn configure(s: &Settings, _msg_win: HWND) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        st.targets = s.capture.clone();
        let hk = parse_hotkey(&s.capture_hotkey);
        if hk.is_none() && !s.capture_hotkey.is_empty() {
            crate::util::log(&format!("workflow: bad capture_hotkey '{}'", s.capture_hotkey));
        }
        if hk != st.hotkey {
            if let Some(w) = st.registered.take() {
                unsafe {
                    let _ = UnregisterHotKey(Some(w), HOTKEY_ID);
                }
            }
            st.hotkey = hk;
            st.taken = false;
        }
    });
}

pub fn register_hotkey(msg_win: HWND) {
    ST.with(|st| {
        let mut st = st.borrow_mut();
        st.win = msg_win;
        if st.held || st.registered.is_some() || msg_win.is_invalid() {
            return;
        }
        if let Some((mods, vk)) = st.hotkey {
            unsafe {
                if RegisterHotKey(Some(msg_win), HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                    st.registered = Some(msg_win);
                    st.taken = false;
                } else if !std::mem::replace(&mut st.taken, true) {
                    crate::util::log("workflow: capture hotkey is taken by another app");
                }
            }
        }
    });
}

/// The shortcut is ours (also while it is given back for a game in front).
pub fn hotkey_works() -> bool {
    ST.with(|st| {
        let st = st.borrow();
        st.registered.is_some() || (st.held && !st.taken && st.hotkey.is_some())
    })
}

pub fn unregister_hotkey(_msg_win: HWND) {
    ST.with(|st| {
        if let Some(w) = st.borrow_mut().registered.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(w), HOTKEY_ID);
            }
        }
    });
}

/// With the app's other shortcuts: given back (`on`) while a game is in front, also one beside
/// which the menu bar and the Dock stay up (ADR-026), and taken again afterwards.
pub fn hold_hotkey(on: bool) {
    let win = ST.with(|st| {
        let mut st = st.borrow_mut();
        st.held = on;
        st.win
    });
    if on {
        unregister_hotkey(win);
    } else {
        register_hotkey(win);
    }
}

pub fn hide() {
    crate::ui::capture::hide_now();
}

// ---------------------------------------------------------------- what goes where

/// The notes from workflow.ini (`capture=`), the default first.
pub fn targets() -> Vec<CaptureTarget> {
    ST.with(|st| st.borrow().targets.clone())
}

/// `text` starts with a target's prefix and a space: which one, and the bytes both take.
pub fn prefix(targets: &[CaptureTarget], text: &str) -> Option<(usize, usize)> {
    let lead = text.len() - text.trim_start().len();
    let (p, _) = text[lead..].split_once(' ')?;
    let p_low = p.to_lowercase();
    targets.iter().position(|t| t.prefix == p_low).map(|i| (i, lead + p.len() + 1))
}

/// Pick the target ("k text" -> prefix k) and write, on this thread (`aroot --capture text`).
/// Returns the target's name.
pub fn append(s: &Settings, text: &str) -> Option<String> {
    append_to(&s.capture, text)
}

fn append_to(targets: &[CaptureTarget], text: &str) -> Option<String> {
    let text = text.trim();
    let (i, skip) = prefix(targets, text).unwrap_or((0, 0));
    let t = targets.get(i)?;
    match write(t, &text[skip..]) {
        Ok(()) => Some(t.name.clone()),
        Err(_) => None,
    }
}

fn write(t: &CaptureTarget, body: &str) -> Result<(), String> {
    let item = note::item(body);
    if item.is_empty() {
        return Err("Nothing to save.".into());
    }
    note::insert(std::path::Path::new(&t.file), &item).inspect_err(|e| crate::util::log(&format!("workflow: capture: nothing written to {}: {e}", t.file)))
}

/// The end of a `save`: its number, and why it failed.
pub type Saved = (u64, Result<(), String>);

static DONE: Mutex<Vec<Saved>> = Mutex::new(Vec::new());
/// Saves on their way.
static BUSY: AtomicUsize = AtomicUsize::new(0);

/// Write `body` to `t` on a worker, one after the other; `win` gets `msg` when it is done
/// (`take_saved`).
pub fn save(id: u64, t: CaptureTarget, body: String, win: HWND, msg: u32) {
    static WORK: crate::system::Serial = crate::system::Serial::new("aroot-capture", false);
    BUSY.fetch_add(1, Ordering::SeqCst);
    let mut job = Job { id, win: win.0 as isize, msg, r: None };
    WORK.run(move || {
        // (The whole job moves in here, so it reports also if this never runs.)
        let job = &mut job;
        let r = write(&t, &body);
        if r.is_ok() {
            crate::util::log(&format!("workflow: captured to {}", t.name));
        }
        job.r = Some(r);
    });
}

/// Reports when it goes: also a job whose worker could not start, so no note is lost silently.
struct Job {
    id: u64,
    win: isize,
    msg: u32,
    r: Option<Result<(), String>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        let r = self.r.take().unwrap_or_else(|| Err("The note could not be written.".into()));
        if let Ok(mut d) = DONE.lock() {
            d.push((self.id, r));
        }
        BUSY.fetch_sub(1, Ordering::SeqCst);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.win as *mut _)), self.msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn take_saved() -> Vec<Saved> {
    DONE.lock().map(|mut d| std::mem::take(&mut *d)).unwrap_or_default()
}

/// Quitting: what was just entered is still written (a moment at most).
pub fn flush() {
    for _ in 0..150 {
        if BUSY.load(Ordering::SeqCst) == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("ctrl+alt+space"), Some((MOD_CONTROL | MOD_ALT, VK_SPACE.0 as u32)));
        assert_eq!(parse_hotkey("Ctrl+Shift+N"), Some((MOD_CONTROL | MOD_SHIFT, b'N' as u32)));
        assert_eq!(parse_hotkey("alt+f9"), Some((MOD_ALT, VK_F9.0 as u32)));
        assert_eq!(parse_hotkey("n"), None);
    }

    fn target(p: &str, name: &str, file: &std::path::Path) -> CaptureTarget {
        CaptureTarget { prefix: p.into(), name: name.into(), file: file.to_string_lossy().into() }
    }

    #[test]
    fn a_prefix_needs_its_space() {
        let f = std::path::Path::new("x.md");
        let t = [target("k", "Konten", f), target("a", "aroot", f)];
        assert_eq!(prefix(&t, "a fix"), Some((1, 2)));
        assert_eq!(prefix(&t, "  K fix"), Some((0, 4)));
        assert_eq!(prefix(&t, "a "), Some((1, 2)), "typed, the text comes next");
        assert_eq!(prefix(&t, "a"), None);
        assert_eq!(prefix(&t, "an idea"), None);
        assert_eq!(prefix(&[], "a fix"), None);
    }

    #[test]
    fn append_routes_and_keeps_placeholder() {
        let dir = std::env::temp_dir().join(format!("aroot-cap-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let a = dir.join("a.md");
        let b = dir.join("b.md");
        std::fs::write(&a, "# Ide\n\n- [ ] one\n- [ ] \n").unwrap();
        let t = [target("k", "Konten", &a), target("a", "aroot", &b)];
        assert_eq!(append_to(&t, "k two").as_deref(), Some("Konten"));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "# Ide\n\n- [ ] one\n- [ ] two\n- [ ] \n");
        assert_eq!(append_to(&t, "a fix pill").as_deref(), Some("aroot"));
        assert!(std::fs::read_to_string(&b).unwrap().ends_with("- [ ] fix pill\n"));
        assert_eq!(append_to(&t, "plain idea").as_deref(), Some("Konten"));
        assert_eq!(append_to(&t, "k ").as_deref(), Some("Konten")); // "k" alone is text, not a prefix
        assert_eq!(append_to(&t, "  "), None);
        assert_eq!(append_to(&[], "x"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
