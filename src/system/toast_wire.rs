//! What Aroot and its notification helper (`aroot-notify.exe`, vault: Notification Takeover)
//! send each other: one `WM_COPYDATA` per message, UTF-8 fields separated by 0x1F, the kind in
//! `dwData`. Shared by both executables (the helper includes this file with `#[path]`), so it
//! uses nothing else of Aroot's.

/// Aroot's receiving window (message-only) and the helper's.
pub const AROOT_CLASS: &str = "arootToasts";
pub const HELPER_CLASS: &str = "arootNotifyHelper";

/// The identity package's background task (`aroot_bgtask.dll`, Windows starts it on every toast:
/// `UserNotificationChangedTrigger`): its WinRT class and its registration name.
pub const TASK_CLASS: &str = "Aroot.NotificationTask";
#[allow(dead_code)] // the helper
pub const TASK_NAME: &str = "Aroot notifications";
/// background task → helper: a toast came or went, compare again.
#[allow(dead_code)] // the helper and the task
pub const WM_HELPER_SYNC: u32 = 0x8000 + 0x51;

/// helper → Aroot: a toast came in (`Toast`).
pub const TAG_ADDED: usize = 0x4E54_0001;
/// helper → Aroot: a toast left Windows' notification center (its id).
pub const TAG_REMOVED: usize = 0x4E54_0002;
/// helper → Aroot: what the helper is doing ("listening", "no-identity", "access=denied", "error: ...").
pub const TAG_STATE: usize = 0x4E54_0003;
/// Aroot → helper: take these toasts out of Windows' notification center (their ids).
pub const TAG_REMOVE: usize = 0x4E54_0010;

const SEP: char = '\u{1f}';
/// Longest fields kept (in characters), like `aroot --notify`.
const TITLE_MAX: usize = 120;
const BODY_MAX: usize = 400;
const APP_MAX: usize = 60;
const PATH_MAX: usize = 400;

/// One toast as the helper read it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Toast {
    /// `UserNotification.Id` (what `RemoveNotification` takes).
    pub id: u32,
    /// The sending app's AppUserModelID (what a click launches, and its `ShowBanner` key).
    pub aumid: String,
    /// The app's display name.
    pub app: String,
    pub title: String,
    pub body: String,
    /// The app's logo saved as a file (may be empty: Aroot then asks the shell for the icon).
    pub logo: String,
}

/// The first `max` characters of `s` with the separator taken out.
fn clip(s: &str, max: usize) -> String {
    s.chars().filter(|&c| c != SEP && c != '\0').take(max).collect()
}

/// A toast as `WM_COPYDATA` bytes (`TAG_ADDED`).
#[allow(dead_code)] // the helper's side
pub fn encode_toast(t: &Toast) -> Vec<u8> {
    [t.id.to_string(), clip(&t.aumid, PATH_MAX), clip(&t.app, APP_MAX), clip(&t.title, TITLE_MAX), clip(&t.body, BODY_MAX), clip(&t.logo, PATH_MAX)].join(&SEP.to_string()).into_bytes()
}

pub fn decode_toast(bytes: &[u8]) -> Option<Toast> {
    let text = String::from_utf8_lossy(bytes);
    let f: Vec<&str> = text.split(SEP).collect();
    if f.len() != 6 {
        return None;
    }
    let id = f[0].parse::<u32>().ok()?;
    if f[1].is_empty() {
        return None;
    }
    Some(Toast { id, aumid: clip(f[1], PATH_MAX), app: clip(f[2], APP_MAX), title: clip(f[3], TITLE_MAX), body: clip(f[4], BODY_MAX), logo: clip(f[5], PATH_MAX) })
}

/// A toast id as bytes (`TAG_REMOVED`).
#[allow(dead_code)] // the helper's side
pub fn encode_id(id: u32) -> Vec<u8> {
    id.to_string().into_bytes()
}

pub fn decode_id(bytes: &[u8]) -> Option<u32> {
    std::str::from_utf8(bytes).ok()?.trim().parse().ok()
}

/// The most ids in one `TAG_REMOVE` (more than Aroot's list holds).
pub const IDS_MAX: usize = 256;

/// Toast ids as bytes (`TAG_REMOVE`).
pub fn encode_ids(ids: &[u32]) -> Vec<u8> {
    ids.iter().take(IDS_MAX).map(|i| i.to_string()).collect::<Vec<_>>().join(" ").into_bytes()
}

#[allow(dead_code)] // the helper's side
pub fn decode_ids(bytes: &[u8]) -> Vec<u32> {
    String::from_utf8_lossy(bytes).split(' ').filter_map(|i| i.parse().ok()).take(IDS_MAX).collect()
}

/// A message with the session's token in front (8 bytes, little-endian). Aroot makes the token
/// when it starts the helper and hands it over on the command line: a message without it came
/// from someone else (any process can put the helper's window handle in wParam).
pub fn seal(token: u64, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.extend_from_slice(&token.to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

/// The message behind the token, None when the token is not `token` (or `token` is 0).
pub fn unseal(token: u64, bytes: &[u8]) -> Option<&[u8]> {
    let (head, rest) = bytes.split_at_checked(8)?;
    (token != 0 && head == token.to_le_bytes()).then_some(rest)
}

/// A file name for an app's cached logo: the AUMID with anything unsafe in a path replaced.
#[allow(dead_code)] // the helper's side
pub fn logo_file_name(aumid: &str) -> String {
    let mut s: String = aumid.chars().take(120).map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect();
    s.push_str(".png");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_session_token_opens_a_message() {
        let m = seal(0x1234_5678_9ABC_DEF0, b"42");
        assert_eq!(unseal(0x1234_5678_9ABC_DEF0, &m), Some(&b"42"[..]));
        assert_eq!(unseal(1, &m), None);
        assert_eq!(unseal(0, &seal(0, b"42")), None);
        assert_eq!(unseal(7, b"short"), None);
    }

    #[test]
    fn toasts_round_trip_and_lose_the_separator() {
        let t = Toast { id: 42, aumid: "Microsoft.Windows.Explorer".into(), app: "File\u{1f} Explorer".into(), title: "Copied".into(), body: "3 items\nto Desktop".into(), logo: String::new() };
        let back = decode_toast(&encode_toast(&t)).unwrap();
        assert_eq!(back.id, 42);
        assert_eq!(back.app, "File Explorer");
        assert_eq!(back.body, "3 items\nto Desktop");
        assert_eq!(back.logo, "");
    }

    #[test]
    fn bad_toasts_are_refused() {
        assert_eq!(decode_toast(b"x\x1fa\x1fb\x1fc\x1fd\x1fe"), None);
        assert_eq!(decode_toast(b"1\x1f\x1fb\x1fc\x1fd\x1fe"), None);
        assert_eq!(decode_toast(b"1\x1fa"), None);
    }

    #[test]
    fn long_fields_are_clipped() {
        let t = Toast { id: 1, aumid: "a".into(), title: "t".repeat(500), ..Default::default() };
        assert_eq!(decode_toast(&encode_toast(&t)).unwrap().title.chars().count(), TITLE_MAX);
    }

    #[test]
    fn ids_round_trip() {
        assert_eq!(decode_id(&encode_id(7)), Some(7));
        assert_eq!(decode_id(b"x"), None);
        assert_eq!(decode_ids(&encode_ids(&[7, u32::MAX, 0])), [7, u32::MAX, 0]);
        assert!(decode_ids(b"").is_empty() && encode_ids(&[]).is_empty());
        assert_eq!(decode_ids(b"1 x 99999999999 2"), [1, 2]);
        assert!(encode_ids(&[u32::MAX; 1000]).len() <= IDS_MAX * 11);
    }

    #[test]
    fn logo_names_are_safe() {
        assert_eq!(logo_file_name("Microsoft.WindowsStore_8wekyb3d8bbwe!App"), "Microsoft.WindowsStore_8wekyb3d8bbwe_App.png");
        assert_eq!(logo_file_name("C:/x\\y"), "C__x_y.png");
    }
}
