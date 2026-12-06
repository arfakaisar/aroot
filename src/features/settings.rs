//! `%APPDATA%\aroot\workflow.ini`: settings of the workflow features (key=value, `#` comments,
//! repeatable keys for lists). Kept apart from config.ini on purpose.

use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct CaptureTarget {
    /// Typed first, followed by a space, to pick this target ("k idea…").
    pub prefix: String,
    pub name: String,
    pub file: String,
}

#[derive(Clone, Debug)]
pub struct Settings {
    /// Every sub-folder that is a git repo or a vault becomes a project.
    pub project_roots: Vec<String>,
    /// Single folders listed as projects.
    pub projects: Vec<String>,
    /// Folder names to leave out of the Projects menu.
    pub project_skip: Vec<String>,
    /// Markdown note with a date table ("Tanggal penting").
    pub today_file: String,
    /// Show the nearest date in the menu bar when it is at most this many days away (0 = never).
    pub today_days: i64,
    pub capture_hotkey: String,
    pub capture: Vec<CaptureTarget>,
    /// Keys this file doesn't know, for a local extension (`features::ext`), in file order.
    pub extra: Vec<(String, String)>,
    mtime: Option<SystemTime>,
}

pub fn path() -> PathBuf {
    crate::config::dir().join("workflow.ini")
}

fn mtime() -> Option<SystemTime> {
    std::fs::metadata(path()).and_then(|m| m.modified()).ok()
}

const TEMPLATE: &str = "\
# aroot workflow settings: Projects, calendar dates, Quick Capture.
# Lists: repeat the key once per line. Changes apply on the next use (no restart).

# Projects menu: every sub-folder with .git or an Obsidian vault becomes a project.
# project_root=C:\\Users\\me\\Projects
# project=C:\\Users\\me\\Notes
# project_skip=old-backup

# Calendar dates: a Markdown note with a table whose first column is a date (\"6 Dec 2026\",
# \"Januari 2027\"). Marked in the calendar (clock click); a dot next to the clock when one is
# at most today_days away (orange at 2 days or less).
# today_file=C:\\Users\\me\\Notes\\Focus.md
today_days=7

# Quick Capture: hotkey + targets (prefix|name|file). The first target is the default.
capture_hotkey=ctrl+alt+space
# capture=i|Ideas|C:\\Users\\me\\Notes\\Inbox.md
";

/// Create workflow.ini with the commented template if it doesn't exist.
pub fn ensure_file() {
    let p = path();
    if !p.exists() {
        let _ = std::fs::create_dir_all(crate::config::dir());
        let _ = std::fs::write(&p, TEMPLATE);
    }
}

impl Settings {
    pub fn load() -> Settings {
        let mtime = mtime();
        // UTF-8 with or without BOM, UTF-16 (PowerShell 5 `>`), or ANSI: decoded like config.ini.
        let text = std::fs::read(path()).map(|b| crate::config::decode(&b)).unwrap_or_default();
        Settings::parse(&text, mtime)
    }

    fn parse(text: &str, mtime: Option<SystemTime>) -> Settings {
        let mut s = Settings {
            project_roots: Vec::new(),
            projects: Vec::new(),
            project_skip: Vec::new(),
            today_file: String::new(),
            today_days: 7,
            capture_hotkey: "ctrl+alt+space".into(),
            capture: Vec::new(),
            extra: Vec::new(),
            mtime,
        };
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().to_string());
            match k.as_str() {
                "project_root" => s.project_roots.push(v),
                "project" => s.projects.push(v),
                "project_skip" => s.project_skip.push(v.to_lowercase()),
                "today_file" => s.today_file = v,
                "today_days" => s.today_days = v.parse().unwrap_or(7),
                "capture_hotkey" => s.capture_hotkey = v,
                "capture" => {
                    let mut parts = v.splitn(3, '|');
                    if let (Some(p), Some(n), Some(f)) = (parts.next(), parts.next(), parts.next()) {
                        s.capture.push(CaptureTarget { prefix: p.trim().to_lowercase(), name: n.trim().into(), file: f.trim().into() });
                    }
                }
                _ => s.extra.push((k, v)),
            }
        }
        s
    }

    /// The last value of a key this file doesn't know (local extensions).
    #[cfg_attr(not(aroot_local), allow(dead_code))] // used by local extensions
    pub fn get(&self, key: &str) -> Option<&str> {
        self.extra.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn changed_on_disk(&self) -> bool {
        mtime() != self.mtime
    }

    /// "Ctrl+Alt+Space" for menus.
    pub fn capture_hotkey_label(&self) -> String {
        self.capture_hotkey
            .split('+')
            .map(|p| {
                let p = p.trim();
                let mut c = p.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join("+")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_bom_and_utf16_files_parse() {
        let text = "project_root=C:\\Proyek\r\ncapture=i|Idé|C:\\n.md\r\n";
        let mut bom = b"\xEF\xBB\xBF".to_vec();
        bom.extend_from_slice(text.as_bytes());
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(text.encode_utf16().flat_map(|u| u.to_le_bytes()));
        for bytes in [bom, utf16] {
            let s = Settings::parse(&crate::config::decode(&bytes), None);
            assert_eq!(s.project_roots, vec!["C:\\Proyek".to_string()]);
            assert_eq!(s.capture.first().map(|c| c.name.as_str()), Some("Idé"));
        }
    }
}
