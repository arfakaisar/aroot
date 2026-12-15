//! Native title bars (vault: Architecture/Native Title Bars): apps that draw their own title bar
//! can't get Aroot's macOS title bar (ADR-024 needs a native caption). Several have their own
//! switch for the system title bar; this turns it on in their settings file, opt-in, per app.
//!
//! Each change is backed up first, exactly (the value as it was, or that it was missing), in
//! `%APPDATA%\aroot\apptitle-backup.json`; Restore puts it back. Only the one key is touched:
//! JSON(C) files get a textual edit of one top-level member (comments, order and formatting of
//! everything else stay as they are), Firefox gets one `user_pref` line in `user.js`.
//!
//! An app that is running may write its settings file over ours, so nothing is written while
//! it has a window: "Quit <App> first". One exception, `TAB_ROW`: Windows Terminal's tab row
//! made opaque while traffic lights are on (Terminal reloads its settings file at once and only
//! writes it from its own Settings page). Whether it runs is read from its top-level windows
//! (EnumWindows → owner pid → image name from a Toolhelp snapshot; no process is opened), only
//! when asked (the pane opening, a click, the CLI): no polling.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::system::json::{self, Value};
use crate::util::log;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One top-level member of a JSON(C) settings file.
    Json,
    /// One `user_pref` line in each Firefox profile's `user.js`.
    UserJs,
}

pub struct App {
    pub id: &'static str,
    pub name: &'static str,
    /// Image names (lower case) of the app's processes.
    pub exes: &'static [&'static str],
    pub kind: Kind,
    /// The JSON key or the Firefox pref.
    pub key: &'static str,
    /// The value that turns the native title bar on (JSON text / pref value).
    pub on: &'static str,
    /// The app's settings files on this PC (none = not installed).
    files: fn() -> Vec<PathBuf>,
}

fn env_dir(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty())
}

fn existing(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    paths.into_iter().filter(|p| p.is_file()).collect()
}

fn terminal_files() -> Vec<PathBuf> {
    let Some(l) = env_dir("LOCALAPPDATA") else { return Vec::new() };
    existing([
        l.join(r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json"),
        l.join(r"Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json"),
        l.join(r"Microsoft\Windows Terminal\settings.json"),
    ])
}

fn code_files(folder: &str) -> Vec<PathBuf> {
    env_dir("APPDATA").map(|a| existing([a.join(folder).join(r"User\settings.json")])).unwrap_or_default()
}

fn firefox_files() -> Vec<PathBuf> {
    let Some(base) = env_dir("APPDATA").map(|a| a.join(r"Mozilla\Firefox")) else { return Vec::new() };
    let Ok(ini) = std::fs::read_to_string(base.join("profiles.ini")) else { return Vec::new() };
    profile_dirs(&ini, &base).into_iter().filter(|d| d.is_dir()).map(|d| d.join("user.js")).collect()
}

/// The profile folders listed in `profiles.ini` (`[ProfileN]` sections: `Path=`, `IsRelative=`).
pub fn profile_dirs(ini: &str, base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut flush = |path: &mut Option<String>, rel: &mut bool| {
        if let Some(p) = path.take() {
            let p = p.replace('/', "\\");
            let d = if *rel { base.join(p) } else { PathBuf::from(p) };
            if !out.contains(&d) {
                out.push(d);
            }
        }
        *rel = true;
    };
    let (mut in_profile, mut path, mut rel) = (false, None, true);
    for line in ini.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[') {
            if in_profile {
                flush(&mut path, &mut rel);
            }
            in_profile = section.len() > 8 && section.to_ascii_lowercase().starts_with("profile");
        } else if in_profile {
            if let Some((k, v)) = line.split_once('=') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "path" => path = Some(v.trim().to_string()),
                    "isrelative" => rel = v.trim() != "0",
                    _ => {}
                }
            }
        }
    }
    if in_profile {
        flush(&mut path, &mut rel);
    }
    out
}

/// Every app this can switch. Keys and values: vault Architecture/Native Title Bars (sources).
pub static CATALOG: [App; 6] = [
    App { id: "terminal", name: "Terminal", exes: &["windowsterminal.exe"], kind: Kind::Json, key: "showTabsInTitlebar", on: "false", files: terminal_files },
    App { id: "vscode", name: "Visual Studio Code", exes: &["code.exe"], kind: Kind::Json, key: "window.titleBarStyle", on: "\"native\"", files: || code_files("Code") },
    App { id: "vscode-insiders", name: "VS Code Insiders", exes: &["code - insiders.exe"], kind: Kind::Json, key: "window.titleBarStyle", on: "\"native\"", files: || code_files("Code - Insiders") },
    App { id: "vscodium", name: "VSCodium", exes: &["vscodium.exe"], kind: Kind::Json, key: "window.titleBarStyle", on: "\"native\"", files: || code_files("VSCodium") },
    App { id: "cursor", name: "Cursor", exes: &["cursor.exe"], kind: Kind::Json, key: "window.titleBarStyle", on: "\"native\"", files: || code_files("Cursor") },
    App { id: "firefox", name: "Firefox", exes: &["firefox.exe"], kind: Kind::UserJs, key: "browser.tabs.inTitlebar", on: "0", files: firefox_files },
];

/// Windows Terminal with its tabs in the title bar draws an acrylic tab row: over a moving
/// wallpaper no patch can follow it without lag. While traffic lights are on, its tab row is
/// opaque (`useAcrylicInTabRow`: false; ADR-024 amendment 2026-12-13). Not a Settings row of its
/// own: it follows the traffic lights switch (`follow_traffic`); backed up and restored like the
/// others (`--restore-shell` puts it back too).
pub static TAB_ROW: App = App { id: "terminal-tabrow", name: "Terminal tab row", exes: &["windowsterminal.exe"], kind: Kind::Json, key: "useAcrylicInTabRow", on: "false", files: terminal_files };

/// Traffic lights on: Terminal's tab row opaque; off: its own value back. Written while Terminal
/// runs too (see the module note). Call off the UI thread (file reads and writes).
pub fn follow_traffic(on: bool) {
    let backup = backup_path();
    let r = if on {
        let files = (TAB_ROW.files)();
        if files.is_empty() {
            return;
        }
        apply_at(&TAB_ROW, &files, &backup)
    } else {
        match load(&backup) {
            Ok(b) if !b.iter().any(|s| s.id == TAB_ROW.id) => return,
            _ => restore_at(Some(&[TAB_ROW.id]), &backup, &|_| false).map(|_| ()),
        }
    };
    log(&format!("apptitle: terminal tab row {} -> {}", if on { "opaque" } else { "as it was" }, r.as_ref().err().map(|e| e.as_str()).unwrap_or("ok")));
}

pub fn catalog() -> &'static [App] {
    &CATALOG
}

pub fn find(id: &str) -> Option<&'static App> {
    CATALOG.iter().find(|a| a.id.eq_ignore_ascii_case(id))
}

// ---------------------------------------------------------------- is it running?

/// Image names (lower case) of the processes that own a top-level window now.
pub fn window_owners() -> HashSet<String> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
    unsafe extern "system" fn cb(h: HWND, lp: LPARAM) -> BOOL {
        let set = &mut *(lp.0 as *mut HashSet<u32>);
        set.insert(crate::system::sysinfo::window_pid(h));
        TRUE
    }
    let mut pids: HashSet<u32> = HashSet::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut pids as *mut _ as isize));
    }
    let mut names: HashMap<u32, String> = HashMap::new();
    crate::system::sysinfo::each_process(|pid, _, n| {
        if pids.contains(&pid) {
            names.insert(pid, n.to_lowercase());
        }
    });
    names.into_values().collect()
}

fn is_running(app: &App, owners: &HashSet<String>) -> bool {
    app.exes.iter().any(|e| owners.contains(*e))
}

// ---------------------------------------------------------------- JSONC: one top-level member

/// A minimal, comment-aware editor for one top-level member of a JSON(C) document. Only the
/// member's own text changes; the rest of the file stays byte for byte.
pub mod jsonc {
    use super::json;
    use std::ops::Range;

    pub struct Member {
        /// The key's text between its quotes.
        pub key: Range<usize>,
        /// Where the member starts (its key's opening quote).
        pub start: usize,
        pub val: Range<usize>,
    }

    fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
        (from..b.len().saturating_sub(pat.len() - 1)).find(|&i| b[i..].starts_with(pat))
    }

    /// Past whitespace, comments and a byte order mark.
    fn ws(b: &[u8], mut i: usize) -> usize {
        while i < b.len() {
            match b[i] {
                b' ' | b'\t' | b'\r' | b'\n' => i += 1,
                0xEF if b[i..].starts_with(&[0xEF, 0xBB, 0xBF]) => i += 3,
                b'/' if b.get(i + 1) == Some(&b'/') => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if b.get(i + 1) == Some(&b'*') => match find(b, i + 2, b"*/") {
                    Some(e) => i = e + 2,
                    None => return b.len(),
                },
                _ => return i,
            }
        }
        i
    }

    fn string_end(b: &[u8], i: usize) -> Option<usize> {
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'\\' => j += 2,
                b'"' => return Some(j + 1),
                _ => j += 1,
            }
        }
        None
    }

    fn value_end(b: &[u8], i: usize) -> Option<usize> {
        match *b.get(i)? {
            b'"' => string_end(b, i),
            b'{' | b'[' => {
                let (mut depth, mut j) = (0usize, i);
                loop {
                    j = ws(b, j);
                    match *b.get(j)? {
                        b'"' => j = string_end(b, j)?,
                        b'{' | b'[' => {
                            depth += 1;
                            j += 1;
                        }
                        b'}' | b']' => {
                            depth -= 1;
                            j += 1;
                            if depth == 0 {
                                return Some(j);
                            }
                        }
                        _ => j += 1,
                    }
                }
            }
            _ => {
                let mut j = i;
                while j < b.len() && !matches!(b[j], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' | b'/') {
                    j += 1;
                }
                (j > i).then_some(j)
            }
        }
    }

    /// The root object's `{`, its `}` and its members in file order.
    pub fn members(text: &str) -> Option<(usize, usize, Vec<Member>)> {
        let b = text.as_bytes();
        let mut i = ws(b, 0);
        if b.get(i) != Some(&b'{') {
            return None;
        }
        let open = i;
        i += 1;
        let mut out = Vec::new();
        loop {
            i = ws(b, i);
            match *b.get(i)? {
                b'}' => return Some((open, i, out)),
                b',' => i += 1,
                b'"' => {
                    let ke = string_end(b, i)?;
                    let mut j = ws(b, ke);
                    if b.get(j) != Some(&b':') {
                        return None;
                    }
                    j = ws(b, j + 1);
                    let ve = value_end(b, j)?;
                    out.push(Member { key: i + 1..ke - 1, start: i, val: j..ve });
                    i = ve;
                }
                _ => return None,
            }
        }
    }

    /// The raw text of top-level `key`'s value (the last one if it appears twice).
    pub fn get<'a>(text: &'a str, key: &str) -> Option<&'a str> {
        let (_, _, ms) = members(text)?;
        ms.iter().rev().find(|m| &text[m.key.clone()] == key).map(|m| &text[m.val.clone()])
    }

    fn eol(text: &str) -> &'static str {
        if text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        }
    }

    fn blank(s: &str) -> bool {
        s.bytes().all(|c| c == b' ' || c == b'\t')
    }

    /// `key` set to `raw` (JSON text): its value replaced where it is, else a new first member
    /// on its own line, indented like the next one. None = not a JSON object we can edit.
    pub fn set(text: &str, key: &str, raw: &str) -> Option<String> {
        json::parse(text).ok()?;
        let want = json::parse(raw).ok()?;
        let (open, close, ms) = members(text)?;
        let mut out = text.to_string();
        let hits: Vec<&Member> = ms.iter().filter(|m| &text[m.key.clone()] == key).collect();
        if !hits.is_empty() {
            for m in hits.iter().rev() {
                out.replace_range(m.val.clone(), raw);
            }
        } else if let Some(first) = ms.first() {
            let ls = text[..first.start].rfind('\n').map_or(0, |p| p + 1);
            let indent = &text[ls..first.start];
            if ls > open && blank(indent) {
                out.insert_str(ls, &format!("{indent}\"{key}\": {raw},{}", eol(text)));
            } else {
                out.insert_str(first.start, &format!("\"{key}\": {raw}, "));
            }
        } else if close == open + 1 {
            let e = eol(text);
            out.insert_str(open + 1, &format!("{e}    \"{key}\": {raw}{e}"));
        } else {
            out.insert_str(open + 1, &format!("{}    \"{key}\": {raw}", eol(text)));
        }
        (json::parse(&out).ok()?.get(key)? == &want).then_some(out)
    }

    /// The last top-level `key` taken out with its comma (its whole line when it has one).
    fn remove_one(text: &str, key: &str) -> Option<String> {
        let (_, _, ms) = members(text)?;
        let b = text.as_bytes();
        let k = ms.iter().rposition(|m| &text[m.key.clone()] == key)?;
        let m = &ms[k];
        let ls = text[..m.start].rfind('\n').map_or(0, |p| p + 1);
        let own_line = blank(&text[ls..m.start]);
        let mut j = m.val.end;
        while j < b.len() && matches!(b[j], b' ' | b'\t') {
            j += 1;
        }
        // The end of the line after `from`, if only blanks follow it there.
        let line_end = |from: usize| {
            let mut e = from;
            while e < b.len() && matches!(b[e], b' ' | b'\t' | b'\r') {
                e += 1;
            }
            (e == b.len() || b[e] == b'\n').then_some((e + 1).min(b.len()))
        };
        let range = if b.get(j) == Some(&b',') {
            match line_end(j + 1) {
                Some(e) if own_line => ls..e,
                _ => {
                    let mut e = j + 1;
                    while e < b.len() && matches!(b[e], b' ' | b'\t') {
                        e += 1;
                    }
                    m.start..e
                }
            }
        } else if k > 0 {
            // The last member: the comma before it goes with it.
            let p = &ms[k - 1];
            p.val.end + text[p.val.end..m.start].find(',')?..m.val.end
        } else {
            match line_end(m.val.end) {
                Some(e) if own_line => ls..e,
                _ => m.start..m.val.end,
            }
        };
        let mut out = text.to_string();
        out.replace_range(range, "");
        Some(out)
    }

    /// Every top-level `key` taken out. None = not a JSON object we can edit.
    pub fn remove(text: &str, key: &str) -> Option<String> {
        json::parse(text).ok()?;
        let mut out = text.to_string();
        for _ in 0..16 {
            if get(&out, key).is_none() {
                return json::parse(&out).ok().map(|_| out);
            }
            out = remove_one(&out, key)?;
        }
        None
    }
}

// ---------------------------------------------------------------- user.js: one pref line

/// Lines of a Firefox `user.js` / `prefs.js`: `user_pref("name", value);`.
pub mod prefline {
    /// The line that sets `pref`.
    pub fn line(pref: &str, value: &str) -> String {
        format!("user_pref(\"{pref}\", {value});")
    }

    fn is_for(line: &str, pref: &str) -> bool {
        let Some(r) = line.trim_start().strip_prefix("user_pref") else { return false };
        let Some(r) = r.trim_start().strip_prefix('(') else { return false };
        let r = r.trim_start();
        let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') else { return false };
        r[1..].strip_prefix(pref).is_some_and(|r| r.starts_with(q))
    }

    /// (start, end without the line break, end with it) of the first line for `pref`.
    fn find(text: &str, pref: &str) -> Option<(usize, usize, usize)> {
        let mut start = 0;
        for l in text.split_inclusive('\n') {
            let end_all = start + l.len();
            let body = l.trim_end_matches(['\n', '\r']);
            if is_for(body, pref) {
                return Some((start, start + body.len(), end_all));
            }
            start = end_all;
        }
        None
    }

    pub fn get(text: &str, pref: &str) -> Option<String> {
        find(text, pref).map(|(s, e, _)| text[s..e].to_string())
    }

    /// The line for `pref` replaced by `new`, or `new` added at the end.
    pub fn set(text: &str, pref: &str, new: &str) -> String {
        let mut out = text.to_string();
        match find(text, pref) {
            Some((s, e, _)) => out.replace_range(s..e, new),
            None => {
                let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
                if text.is_empty() {
                    out = format!("{new}{eol}");
                } else if text.ends_with('\n') {
                    out.push_str(&format!("{new}{eol}"));
                } else {
                    out.push_str(&format!("{eol}{new}"));
                }
            }
        }
        out
    }

    /// The line for `pref` taken out with its line break (the one before it at the very end).
    pub fn remove(text: &str, pref: &str) -> String {
        let mut out = text.to_string();
        if let Some((s, e, all)) = find(text, pref) {
            if all > e {
                out.replace_range(s..all, "");
            } else {
                let s = if text[..s].ends_with("\r\n") { s - 2 } else if text[..s].ends_with('\n') { s - 1 } else { s };
                out.replace_range(s..e, "");
            }
        }
        out
    }
}

// ---------------------------------------------------------------- the backup

/// One saved original value.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub id: String,
    pub file: String,
    /// `json`, `userjs` or `prefsjs` (Firefox's own copy, put back on restore).
    pub kind: String,
    pub key: String,
    /// The value's JSON text / the pref's whole line, as it was; None = it was missing.
    pub prior: Option<String>,
    /// The file did not exist (removed again when it holds nothing else).
    pub created: bool,
}

pub fn backup_path() -> PathBuf {
    crate::config::dir().join("apptitle-backup.json")
}

pub fn render(b: &[Saved]) -> String {
    use crate::system::look::esc;
    let mut s = String::from("{\n  \"version\": 1,\n  \"files\": [\n");
    for (i, x) in b.iter().enumerate() {
        let prior = x.prior.as_ref().map_or("null".to_string(), |p| format!("\"{}\"", esc(p)));
        s.push_str(&format!(
            "    {{\"id\": \"{}\", \"file\": \"{}\", \"kind\": \"{}\", \"key\": \"{}\", \"prior\": {prior}, \"created\": {}}}",
            esc(&x.id),
            esc(&x.file),
            esc(&x.kind),
            esc(&x.key),
            x.created
        ));
        s.push_str(if i + 1 < b.len() { ",\n" } else { "\n" });
    }
    s.push_str("  ]\n}\n");
    s
}

pub fn parse(text: &str) -> Option<Vec<Saved>> {
    let doc = json::parse(text).ok()?;
    let mut out = Vec::new();
    for x in doc.get("files")?.arr()? {
        let prior = match x.get("prior")? {
            Value::Null => None,
            v => Some(v.str()?.to_string()),
        };
        out.push(Saved {
            id: x.get("id")?.str()?.into(),
            file: x.get("file")?.str()?.into(),
            kind: x.get("kind")?.str()?.into(),
            key: x.get("key")?.str()?.into(),
            prior,
            created: x.get("created")?.bool()?,
        });
    }
    Some(out)
}

/// Missing file = nothing saved; a file that can't be read is an error (never overwritten).
fn load(path: &Path) -> Result<Vec<Saved>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => parse(&t).ok_or_else(|| format!("{} is unreadable; fix or remove it first", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn save(path: &Path, b: &[Saved]) -> Result<(), String> {
    if b.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove {}: {e}", path.display())),
        };
    }
    write_file(path, &render(b))
}

fn read_opt(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(b) => String::from_utf8(b).map(Some).map_err(|_| format!("{} is not UTF-8; left as it is", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Written next to it, then renamed over it (never half a file).
fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".aroot-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot write {}: {e}", path.display())
    })
}

fn same_json(a: &str, b: &str) -> bool {
    matches!((json::parse(a), json::parse(b)), (Ok(x), Ok(y)) if x == y)
}

// ---------------------------------------------------------------- apply / restore

/// Back up (first time only) and set `app`'s switch in `files`. Nothing is written when the
/// backup can't be saved; a file already saved keeps its first backup (the real original).
pub fn apply_at(app: &App, files: &[PathBuf], backup: &Path) -> Result<(), String> {
    let mut b = load(backup)?;
    let has = |b: &[Saved], f: &str| b.iter().any(|s| s.id == app.id && s.file.eq_ignore_ascii_case(f));
    let mut writes: Vec<(PathBuf, String)> = Vec::new();
    for f in files {
        let fs = f.to_string_lossy().into_owned();
        match app.kind {
            Kind::Json => {
                let Some(text) = read_opt(f)? else { continue };
                let cur = jsonc::get(&text, app.key);
                if cur.is_some_and(|c| same_json(c, app.on)) {
                    continue;
                }
                let new = jsonc::set(&text, app.key, app.on).ok_or_else(|| format!("{fs} could not be read as JSON; nothing changed"))?;
                if !has(&b, &fs) {
                    b.push(Saved { id: app.id.into(), file: fs, kind: "json".into(), key: app.key.into(), prior: cur.map(str::to_string), created: false });
                }
                writes.push((f.clone(), new));
            }
            Kind::UserJs => {
                let text = read_opt(f)?;
                let want = prefline::line(app.key, app.on);
                let cur = text.as_deref().and_then(|t| prefline::get(t, app.key));
                if cur.as_deref().is_some_and(|c| c.trim() == want) {
                    continue;
                }
                if !has(&b, &fs) {
                    b.push(Saved { id: app.id.into(), file: fs, kind: "userjs".into(), key: app.key.into(), prior: cur, created: text.is_none() });
                    // Firefox copies the value into prefs.js; Restore puts that line back too.
                    if let Some(p) = f.parent().map(|d| d.join("prefs.js")) {
                        if let Some(pt) = read_opt(&p)? {
                            let ps = p.to_string_lossy().into_owned();
                            if !has(&b, &ps) {
                                b.push(Saved { id: app.id.into(), file: ps, kind: "prefsjs".into(), key: app.key.into(), prior: prefline::get(&pt, app.key), created: false });
                            }
                        }
                    }
                }
                writes.push((f.clone(), prefline::set(text.as_deref().unwrap_or(""), app.key, &want)));
            }
        }
    }
    if writes.is_empty() {
        return Ok(());
    }
    save(backup, &b)?;
    let failed: Vec<String> = writes.iter().filter_map(|(f, t)| write_file(f, t).err()).collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("{} (Restore puts back what was written)", failed.join("; ")))
    }
}

/// Put one saved value back.
fn restore_one(s: &Saved) -> Result<(), String> {
    let f = Path::new(&s.file);
    let Some(text) = read_opt(f)? else { return Ok(()) };
    let new = match s.kind.as_str() {
        "json" => match &s.prior {
            Some(raw) => jsonc::set(&text, &s.key, raw),
            None => jsonc::remove(&text, &s.key),
        }
        .ok_or_else(|| format!("{} could not be read as JSON", s.file))?,
        "userjs" | "prefsjs" => match &s.prior {
            Some(line) => prefline::set(&text, &s.key, line),
            None => prefline::remove(&text, &s.key),
        },
        k => return Err(format!("unknown kind {k}")),
    };
    if s.created && new.trim().is_empty() {
        return std::fs::remove_file(f).map_err(|e| format!("cannot remove {}: {e}", s.file));
    }
    if new == text {
        return Ok(());
    }
    write_file(f, &new)
}

/// What a restore did (app ids).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub done: Vec<String>,
    /// Running apps: left saved until they are closed.
    pub busy: Vec<String>,
    pub failed: Vec<String>,
}

/// Put back the saved values of `ids` (None = all) and drop them from the backup. Apps for
/// which `running` says yes are left saved.
pub fn restore_at(ids: Option<&[&str]>, backup: &Path, running: &dyn Fn(&str) -> bool) -> Result<Restored, String> {
    let b = load(backup)?;
    let mut keep = Vec::new();
    let mut out = Restored::default();
    let note = |v: &mut Vec<String>, id: &str| {
        if !v.iter().any(|x| x == id) {
            v.push(id.into());
        }
    };
    for s in b {
        if ids.is_some_and(|ids| !ids.iter().any(|i| i.eq_ignore_ascii_case(&s.id))) {
            keep.push(s);
        } else if running(&s.id) {
            note(&mut out.busy, &s.id);
            keep.push(s);
        } else {
            match restore_one(&s) {
                Ok(()) => note(&mut out.done, &s.id),
                Err(e) => {
                    log(&format!("apptitle: restore {}: {e}", s.file));
                    note(&mut out.failed, &s.id);
                    keep.push(s);
                }
            }
        }
    }
    out.done.retain(|d| !out.failed.contains(d));
    save(backup, &keep)?;
    Ok(out)
}

// ---------------------------------------------------------------- state and the public calls

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub id: &'static str,
    pub name: &'static str,
    /// Its settings file exists.
    pub installed: bool,
    /// The native title bar is set in every settings file.
    pub on: bool,
    /// Aroot saved the original (Restore puts it back).
    pub saved: bool,
    /// It has a window open (settings are not written then).
    pub running: bool,
}

fn is_on(app: &App, f: &Path) -> bool {
    let Ok(Some(text)) = read_opt(f) else { return false };
    match app.kind {
        Kind::Json => jsonc::get(&text, app.key).is_some_and(|v| same_json(v, app.on)),
        Kind::UserJs => prefline::get(&text, app.key).is_some_and(|l| l.trim() == prefline::line(app.key, app.on)),
    }
}

fn status_of(app: &'static App, saved: &[Saved], owners: &HashSet<String>) -> Status {
    let files = (app.files)();
    Status {
        id: app.id,
        name: app.name,
        installed: !files.is_empty(),
        on: !files.is_empty() && files.iter().all(|f| is_on(app, f)),
        saved: saved.iter().any(|s| s.id == app.id),
        running: is_running(app, owners),
    }
}

pub fn state(id: &str) -> Option<Status> {
    let app = find(id)?;
    Some(status_of(app, &load(&backup_path()).unwrap_or_default(), &window_owners()))
}

/// Every app's state (one window/process snapshot for all).
pub fn statuses() -> Vec<Status> {
    let saved = load(&backup_path()).unwrap_or_default();
    let owners = window_owners();
    CATALOG.iter().map(|a| status_of(a, &saved, &owners)).collect()
}

/// Turn the native title bar on for `id`. Refused while the app is running.
pub fn apply(id: &str) -> Result<(), String> {
    let app = find(id).ok_or_else(|| format!("no app called {id}"))?;
    if is_running(app, &window_owners()) {
        return Err(format!("Quit {} first", app.name));
    }
    let files = (app.files)();
    if files.is_empty() {
        return Err(format!("{} is not installed (no settings file)", app.name));
    }
    let r = apply_at(app, &files, &backup_path());
    log(&format!("apptitle: apply {id} -> {}", r.as_ref().err().map(|e| e.as_str()).unwrap_or("ok")));
    r
}

/// Put back what Aroot changed for `ids` (None = every app). Running apps stay saved.
pub fn restore(ids: Option<&[&str]>) -> Result<Restored, String> {
    if let Some(ids) = ids {
        if let Some(bad) = ids.iter().find(|i| find(i).is_none()) {
            return Err(format!("no app called {bad}"));
        }
    }
    let owners = window_owners();
    let r = restore_at(ids, &backup_path(), &|id| find(id).is_some_and(|a| is_running(a, &owners)));
    log(&format!("apptitle: restore -> {r:?}"));
    r
}

pub fn restore_all() -> Result<Restored, String> {
    restore(None)
}

/// `aroot --app-titlebars list | apply <id> | restore [ids…]`.
pub fn cli(args: &[String]) -> i32 {
    let verb = args.first().map(|s| s.as_str()).unwrap_or("list");
    let rest: Vec<&str> = args.iter().skip(1).map(|s| s.as_str()).take_while(|a| !a.starts_with("--")).collect();
    match verb {
        "list" | "status" => {
            for s in statuses() {
                let state = if !s.installed { "not-installed" } else if s.on { "on" } else { "off" };
                println!("{:<16} {:<14} {}{}{}", s.id, state, s.name, if s.saved { " (saved)" } else { "" }, if s.running { " (running)" } else { "" });
            }
            0
        }
        "apply" => {
            if rest.is_empty() {
                println!("usage: aroot --app-titlebars apply <id>");
                return 2;
            }
            let mut code = 0;
            for id in &rest {
                match apply(id) {
                    Ok(()) => println!("applied {id} (takes effect next launch)"),
                    Err(e) => {
                        println!("error: {id}: {e}");
                        code = 1;
                    }
                }
            }
            code
        }
        "restore" => match restore(if rest.is_empty() { None } else { Some(&rest) }) {
            Ok(r) => {
                println!("restored {}", if r.done.is_empty() { "nothing".into() } else { r.done.join(" ") });
                for id in &r.busy {
                    println!("running: quit {} first, then run aroot --app-titlebars restore {id} (the backup is kept)", find(id).map_or(id.as_str(), |a| a.name));
                }
                if !r.failed.is_empty() {
                    println!("failed: {} (the backup is kept)", r.failed.join(" "));
                }
                i32::from(!r.failed.is_empty() || !r.busy.is_empty())
            }
            Err(e) => {
                println!("error: {e}");
                1
            }
        },
        v => {
            println!("unknown verb {v:?} (list | apply <id> | restore [ids])");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TERMINAL: &str = "// This file was initially generated by Windows Terminal\r\n{\r\n    \"$help\": \"https://aka.ms/terminal-documentation\",\r\n    \"actions\": [\r\n        // a comment, with a \"key\": in it\r\n        { \"command\": \"paste\", \"keys\": \"ctrl+v\" },\r\n    ],\r\n    /* block } comment */\r\n    \"copyFormatting\": \"none\",\r\n    \"profiles\": { \"defaults\": {}, \"list\": [] },\r\n}\r\n";

    #[test]
    fn jsonc_insert_and_remove_round_trip() {
        let on = jsonc::set(TERMINAL, "showTabsInTitlebar", "false").unwrap();
        assert!(on.contains("{\r\n    \"showTabsInTitlebar\": false,\r\n    \"$help\""), "{on}");
        assert_eq!(json::parse(&on).unwrap().get("showTabsInTitlebar"), Some(&Value::Bool(false)));
        assert!(on.contains("/* block } comment */") && on.contains("// a comment"));
        assert_eq!(jsonc::remove(&on, "showTabsInTitlebar").unwrap(), TERMINAL);
    }

    #[test]
    fn jsonc_replace_round_trip() {
        let vs = "{\n\t\"editor.fontSize\": 14, // big\n\t\"window.titleBarStyle\": \"custom\",\n\t\"files.exclude\": {\"**/.git\": true,},\n}";
        let prior = jsonc::get(vs, "window.titleBarStyle").unwrap();
        assert_eq!(prior, "\"custom\"");
        let on = jsonc::set(vs, "window.titleBarStyle", "\"native\"").unwrap();
        assert_eq!(on, vs.replace("\"custom\"", "\"native\""));
        assert_eq!(jsonc::set(&on, "window.titleBarStyle", prior).unwrap(), vs);
    }

    #[test]
    fn jsonc_last_member_and_inline() {
        // The key as the last member (no comma after it): the comma before it goes.
        let a = "{\n  \"a\": 1,\n  \"k\": true\n}";
        assert_eq!(jsonc::remove(a, "k").unwrap(), "{\n  \"a\": 1\n}");
        // One line: inserted and removed inline.
        let b = "{\"a\": [1, {\"k\": 2}], \"b\": null}";
        let on = jsonc::set(b, "k", "false").unwrap();
        assert_eq!(on, "{\"k\": false, \"a\": [1, {\"k\": 2}], \"b\": null}");
        assert_eq!(jsonc::remove(&on, "k").unwrap(), b);
        // Nested keys of the same name are not top-level members.
        assert_eq!(jsonc::get(b, "k"), None);
        // Empty object, comments-only object, not an object.
        assert_eq!(json::parse(&jsonc::set("{}", "k", "1").unwrap()).unwrap().get("k"), Some(&Value::Num(1.0)));
        assert!(jsonc::set("{ /* x */ }", "k", "1").is_some());
        assert!(jsonc::set("[1]", "k", "1").is_none());
        assert!(jsonc::set("{\"a\": }", "k", "1").is_none());
        // A missing key: nothing to remove, nothing changes.
        assert_eq!(jsonc::remove(TERMINAL, "nope").unwrap(), TERMINAL);
    }

    #[test]
    fn user_js_round_trips() {
        let pref = "browser.tabs.inTitlebar";
        let want = prefline::line(pref, "0");
        assert_eq!(want, "user_pref(\"browser.tabs.inTitlebar\", 0);");
        for orig in ["", "user_pref(\"a\", 1);\n", "user_pref(\"a\", 1);", "// c\r\nuser_pref(\"a\", 1);\r\n"] {
            let on = prefline::set(orig, pref, &want);
            assert_eq!(prefline::get(&on, pref).as_deref(), Some(want.as_str()));
            assert_eq!(prefline::remove(&on, pref), orig, "{orig:?}");
        }
        let had = "user_pref(\"x\", true);\n  user_pref('browser.tabs.inTitlebar', 1);\nuser_pref(\"y\", 2);\n";
        let prior = prefline::get(had, pref).unwrap();
        assert_eq!(prior, "  user_pref('browser.tabs.inTitlebar', 1);");
        let on = prefline::set(had, pref, &want);
        assert_eq!(prefline::set(&on, pref, &prior), had);
        // A longer pref with the same start is another pref.
        assert_eq!(prefline::get("user_pref(\"browser.tabs.inTitlebarX\", 0);", pref), None);
    }

    #[test]
    fn profiles_ini() {
        let ini = "[Install308046B0AF4A39CB]\nDefault=Profiles/abc.default-release\n\n[Profile1]\nName=default\nIsRelative=1\nPath=Profiles/xyz.default\n\n[Profile0]\nName=work\nIsRelative=0\nPath=D:\\FF\\work\n\n[General]\nVersion=2\n";
        let d = profile_dirs(ini, Path::new(r"C:\A\Firefox"));
        assert_eq!(d, vec![PathBuf::from(r"C:\A\Firefox\Profiles\xyz.default"), PathBuf::from(r"D:\FF\work")]);
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aroot-apptitle-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn backup_text_round_trips() {
        let b = vec![
            Saved { id: "vscode".into(), file: r"C:\x\settings.json".into(), kind: "json".into(), key: "window.titleBarStyle".into(), prior: Some("\"custom\"".into()), created: false },
            Saved { id: "terminal".into(), file: r"C:\y\settings.json".into(), kind: "json".into(), key: "showTabsInTitlebar".into(), prior: None, created: false },
        ];
        assert_eq!(parse(&render(&b)).unwrap(), b);
    }

    #[test]
    fn apply_restore_json_present_and_missing() {
        let d = tmp("json");
        let backup = d.join("apptitle-backup.json");
        let term = &CATALOG[0];
        let code = &CATALOG[1];
        let (tf, cf) = (d.join("terminal.json"), d.join("code.json"));
        let code_text = "{\n    \"window.titleBarStyle\": \"custom\", // mine\n    \"editor.tabSize\": 2,\n}\n";
        std::fs::write(&tf, TERMINAL).unwrap();
        std::fs::write(&cf, code_text).unwrap();
        apply_at(term, std::slice::from_ref(&tf), &backup).unwrap();
        apply_at(code, std::slice::from_ref(&cf), &backup).unwrap();
        assert!(is_on(term, &tf) && is_on(code, &cf));
        let saved = load(&backup).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0].prior, None);
        assert_eq!(saved[1].prior.as_deref(), Some("\"custom\""));
        // Applying again keeps the first backup.
        apply_at(code, std::slice::from_ref(&cf), &backup).unwrap();
        assert_eq!(load(&backup).unwrap(), saved);
        // A running app is left saved.
        let r = restore_at(None, &backup, &|id| id == "vscode").unwrap();
        assert_eq!((r.done, r.busy), (vec!["terminal".to_string()], vec!["vscode".to_string()]));
        assert_eq!(std::fs::read_to_string(&tf).unwrap(), TERMINAL);
        let r = restore_at(Some(&["vscode"]), &backup, &|_| false).unwrap();
        assert_eq!(r.done, vec!["vscode".to_string()]);
        assert_eq!(std::fs::read_to_string(&cf).unwrap(), code_text);
        assert!(!backup.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn terminal_tab_row_follows_and_restores() {
        let d = tmp("tabrow");
        let backup = d.join("apptitle-backup.json");
        let tf = d.join("terminal.json");
        let mine = TERMINAL.replace("\"copyFormatting\": \"none\",", "\"copyFormatting\": \"none\",\r\n    \"useAcrylicInTabRow\": true, // mine");
        std::fs::write(&tf, &mine).unwrap();
        // The native-look switch and the tab row: two keys of one file, each saved on its own.
        apply_at(&CATALOG[0], std::slice::from_ref(&tf), &backup).unwrap();
        apply_at(&TAB_ROW, std::slice::from_ref(&tf), &backup).unwrap();
        assert!(is_on(&TAB_ROW, &tf) && is_on(&CATALOG[0], &tf));
        let text = std::fs::read_to_string(&tf).unwrap();
        assert!(text.contains("\"useAcrylicInTabRow\": false, // mine"), "{text}");
        assert!(text.contains("/* block } comment */"), "comments stay: {text}");
        let saved = load(&backup).unwrap();
        assert_eq!(saved.iter().find(|s| s.id == TAB_ROW.id).and_then(|s| s.prior.as_deref()), Some("true"));
        // Off: only the tab row back; the native-look switch stays saved.
        let r = restore_at(Some(&[TAB_ROW.id]), &backup, &|_| false).unwrap();
        assert_eq!(r.done, vec![TAB_ROW.id.to_string()]);
        assert!(std::fs::read_to_string(&tf).unwrap().contains("\"useAcrylicInTabRow\": true, // mine"));
        assert_eq!(load(&backup).unwrap().len(), 1);
        restore_at(None, &backup, &|_| false).unwrap();
        assert_eq!(std::fs::read_to_string(&tf).unwrap(), mine);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn apply_restore_firefox() {
        let d = tmp("ff");
        let backup = d.join("apptitle-backup.json");
        let ff = &CATALOG[5];
        // Profile 1: no user.js, prefs.js without the pref. Profile 2: user.js sets it to 1.
        let (p1, p2) = (d.join("p1"), d.join("p2"));
        std::fs::create_dir_all(&p1).unwrap();
        std::fs::create_dir_all(&p2).unwrap();
        let prefs = "// Mozilla User Preferences\n\nuser_pref(\"app.x\", 1);\n";
        std::fs::write(p1.join("prefs.js"), prefs).unwrap();
        let u2 = "user_pref(\"browser.tabs.inTitlebar\", 1);\nuser_pref(\"b\", 2);\n";
        std::fs::write(p2.join("user.js"), u2).unwrap();
        let files = [p1.join("user.js"), p2.join("user.js")];
        apply_at(ff, &files, &backup).unwrap();
        assert!(files.iter().all(|f| is_on(ff, f)));
        // Firefox copies the value into prefs.js when it starts.
        std::fs::write(p1.join("prefs.js"), format!("{prefs}user_pref(\"browser.tabs.inTitlebar\", 0);\n")).unwrap();
        let r = restore_at(None, &backup, &|_| false).unwrap();
        assert_eq!(r.done, vec!["firefox".to_string()]);
        assert!(!p1.join("user.js").exists(), "created user.js removed again");
        assert_eq!(std::fs::read_to_string(p1.join("prefs.js")).unwrap(), prefs);
        assert_eq!(std::fs::read_to_string(p2.join("user.js")).unwrap(), u2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn catalog_is_sound() {
        let mut ids = HashSet::new();
        for a in &CATALOG {
            assert!(ids.insert(a.id), "{}", a.id);
            assert!(a.exes.iter().all(|e| e.ends_with(".exe") && *e == e.to_lowercase()), "{}", a.id);
            if a.kind == Kind::Json {
                assert!(json::parse(a.on).is_ok(), "{}", a.id);
            }
        }
    }
}
