//! What a result offers (its action list and shortcuts) and running it.

use super::*;

pub(super) fn runnable(path: &str) -> bool {
    let l = path.to_lowercase();
    [".exe", ".lnk", ".bat", ".cmd", ".msc", ".cpl", ".ps1"].iter().any(|e| l.ends_with(e))
}

pub(super) fn primary_label(h: &Hit) -> (String, char) {
    match &h.act {
        Act::Open(_) if h.kind == Kind::Folder => ("Open".into(), '\u{E838}'),
        Act::Open(_) if h.kind == Kind::Web => ("Open".into(), '\u{E774}'),
        Act::Open(_) => ("Open".into(), '\u{E8A7}'),
        Act::Copy(_) => ("Copy Result".into(), '\u{E8C8}'),
        Act::Window(_) => ("Switch To".into(), '\u{E8A7}'),
        Act::Project { .. } => crate::features::ext::project_verb().map_or(("Open Terminal Here".into(), '\u{E756}'), |(t, g)| (t.into(), g)),
        Act::System(_) => (h.name.clone(), '\u{E768}'),
        Act::Clip(_) => ("Copy Again".into(), '\u{E8C8}'),
        Act::Shell(_) => ("Run in Terminal".into(), '\u{E756}'),
    }
}

/// The action list for a result, primary first.
pub(super) fn actions(h: &Hit) -> Vec<ActRow> {
    let (label, glyph) = primary_label(h);
    let mut v = vec![ActRow { action: Action::Primary, label, hint: "Enter", glyph }];
    let a = |action, label: &str, hint, glyph| ActRow { action, label: label.to_string(), hint, glyph };
    let path = h.path.as_deref();
    match (&h.act, h.kind) {
        (Act::Window(_), _) => v.push(a(Action::CloseWindow, "Close Window", "Ctrl+W", '\u{E711}')),
        (Act::Project { vault, .. }, _) => {
            v.push(a(Action::Reveal, "Open in File Explorer", "Ctrl+Enter", '\u{E838}'));
            v.push(a(Action::Terminal, "Open in Terminal", "Ctrl+T", '\u{E756}'));
            if vault.is_some() {
                v.push(a(Action::Vault, "Open Vault in Obsidian", "", '\u{E8F1}'));
            }
        }
        _ => {
            if let Some(p) = path {
                if runnable(p) || h.kind == Kind::App {
                    v.push(a(Action::Admin, "Run as Administrator", "Ctrl+Shift+Enter", '\u{E7EF}'));
                }
                if h.kind != Kind::App && h.kind != Kind::Folder {
                    v.push(a(Action::OpenWith, "Open With…", "Ctrl+O", '\u{E7AC}'));
                }
                v.push(a(Action::Reveal, "Show in File Explorer", "Ctrl+Enter", '\u{E838}'));
                if h.kind == Kind::Folder {
                    v.push(a(Action::Terminal, "Open in Terminal", "Ctrl+T", '\u{E756}'));
                }
            }
        }
    }
    let copy_label = match (&h.act, h.kind) {
        (Act::Window(_), _) => Some("Copy Title"),
        (Act::Copy(_), _) | (Act::Clip(_), _) => None,
        (Act::Open(_), Kind::Setting) => Some("Copy Link"),
        (Act::Open(_), Kind::Web) => Some("Copy Link"),
        _ if path.is_some() => Some("Copy Path"),
        _ => None,
    };
    if let Some(l) = copy_label.filter(|_| !h.copy.is_empty()) {
        v.push(a(Action::Copy, l, "Ctrl+C", '\u{E8C8}'));
    }
    if path.is_some() && !matches!(h.act, Act::Project { .. }) {
        v.push(a(Action::Properties, "Properties", "Alt+Enter", '\u{E946}'));
    }
    v
}

pub(super) fn exec(verb: Option<&str>, file: &str, params: Option<&str>, dir: Option<&str>) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let v = verb.map(HSTRING::from);
        let f = HSTRING::from(file);
        let p = params.map(HSTRING::from);
        let d = dir.map(HSTRING::from);
        let pc = |h: &Option<HSTRING>| h.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null());
        let r = ShellExecuteW(None, pc(&v), &f, pc(&p), pc(&d), SW_SHOWNORMAL);
        let ok = r.0 as isize > 32;
        if !ok {
            log(&format!("spotlight: could not run {file}"));
        }
        ok
    }
}

pub(super) fn wt_available() -> bool {
    std::env::var_os("LOCALAPPDATA").is_some_and(|l| std::path::Path::new(&l).join("Microsoft\\WindowsApps\\wt.exe").exists())
}

/// A terminal in `dir` (Windows Terminal when installed, else PowerShell), optionally running
/// `cmd` and staying open.
pub(super) fn terminal(dir: &str, cmd: Option<&str>) {
    let ps = |c: &str| format!("-NoExit -Command \"{}\"", c.replace('"', "\\\""));
    if wt_available() {
        let d = quote_dir(dir);
        let args = match cmd {
            // In wt's command line `;` separates wt commands: escape it.
            Some(c) => format!("-w new -d {d} pwsh {}", ps(c).replace(';', "\\;")),
            None => format!("-w new -d {d}"),
        };
        if exec(None, "wt.exe", Some(&args), Some(dir)) {
            return;
        }
    }
    let args = cmd.map(ps).unwrap_or_else(|| "-NoExit".into());
    if !exec(None, "pwsh.exe", Some(&args), Some(dir)) {
        exec(None, "powershell.exe", Some(&args), Some(dir));
    }
}

/// `dir` in quotes for a command line: backslashes before the closing quote are doubled, or
/// a drive root (`D:\`) would escape it (`"D:\"`).
fn quote_dir(dir: &str) -> String {
    let trail = dir.len() - dir.trim_end_matches('\\').len();
    format!("\"{dir}{}\"", "\\".repeat(trail))
}

pub(super) fn home() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
}

/// Run an action (UI thread, posted out of the key handler while Spotlight still has the
/// foreground, so a started app may take it over).
pub(super) fn perform(h: &Hit, action: Action) {
    let path = h.path.clone();
    match action {
        Action::Primary => match &h.act {
            Act::Open(t) => {
                shell::shell_open(t, None);
            }
            Act::Copy(v) => search::copy_text(v),
            Act::Window(w) => shell::activate_window(HWND(*w as *mut _)),
            Act::Project { path, name, git, vault } => {
                let p = crate::features::projects::Project {
                    name: name.clone(),
                    path: path.clone(),
                    git: *git,
                    branch: None,
                    vault: vault.clone(),
                    places: Vec::new(),
                };
                let s = crate::features::settings::Settings::load();
                crate::features::projects::open(&p, &s);
            }
            Act::System(sys) => {
                use windows::Win32::System::Shutdown::*;
                match sys {
                    Sys::Lock => shell::lock(),
                    Sys::Sleep => shell::sleep(),
                    Sys::Restart => crate::ui::dialog::confirm_exit(EWX_REBOOT),
                    Sys::ShutDown => crate::ui::dialog::confirm_exit(EWX_SHUTDOWN | EWX_POWEROFF),
                    Sys::LogOut => crate::ui::dialog::confirm_exit(EWX_LOGOFF),
                    Sys::EmptyTrash => shell::empty_recycle_bin(HWND(CTRL.with(|c| c.get()) as *mut _)),
                }
            }
            // Handled on the search worker (it holds the history items).
            Act::Clip(_) => {}
            Act::Shell(cmd) => {
                let c = cmd.trim();
                if c.to_lowercase().starts_with("shell:") {
                    shell::shell_open(c, None);
                } else {
                    terminal(&home(), Some(c));
                }
            }
        },
        Action::Admin => {
            if let Some(p) = path {
                exec(Some("runas"), &p, None, None);
            }
        }
        Action::Reveal => {
            if let Some(p) = path {
                shell::shell_open("explorer.exe", Some(&format!("/select,\"{p}\"")));
            }
        }
        Action::OpenWith => {
            if let Some(p) = path {
                exec(None, "rundll32.exe", Some(&format!("shell32.dll,OpenAs_RunDLL {p}")), None);
            }
        }
        Action::Properties => {
            if let Some(p) = path {
                crate::system::properties::open(vec![p], None);
            }
        }
        Action::Terminal => {
            if let Some(p) = path {
                let dir = if std::path::Path::new(&p).is_dir() { p } else { std::path::Path::new(&p).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or(p) };
                terminal(&dir, None);
            }
        }
        Action::CloseWindow => {
            if let Act::Window(w) = h.act {
                shell::close_window(HWND(w as *mut _));
            }
        }
        Action::Vault => {
            if let Act::Project { vault: Some(v), .. } = &h.act {
                crate::features::projects::open_vault(v);
            }
        }
        Action::Copy => search::copy_text(&h.copy),
    }
}

#[cfg(test)]
mod tests {
    use super::quote_dir;

    #[test]
    fn quoted_dir_keeps_its_closing_quote() {
        assert_eq!(quote_dir("D:\\"), "\"D:\\\\\"");
        assert_eq!(quote_dir("C:\\Users\\me"), "\"C:\\Users\\me\"");
    }
}
