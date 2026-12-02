//! Projects menu: scan project folders, then open a terminal there, the vault, a Studio place,
//! or Explorer. Folders are read only when the menu opens.

use std::path::{Path, PathBuf};

use windows::core::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::settings::Settings;
use crate::util::log;

#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    pub path: String,
    pub git: bool,
    pub branch: Option<String>,
    pub vault: Option<String>,
    /// Roblox place files (`build/*.rbxl`, `*.rbxl`) of a Rojo project.
    pub places: Vec<String>,
}

fn is_vault(p: &Path) -> bool {
    p.join(".obsidian").is_dir()
}

/// Vault of a project folder: itself, `vault/`, a child vault (`Creator-Vault`), or `<child>/vault`.
fn find_vault(dir: &Path) -> Option<PathBuf> {
    if is_vault(dir) {
        return Some(dir.to_path_buf());
    }
    if is_vault(&dir.join("vault")) {
        return Some(dir.join("vault"));
    }
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    children.sort();
    children.iter().find(|c| is_vault(c)).cloned().or_else(|| children.iter().map(|c| c.join("vault")).find(|v| is_vault(v)))
}

fn git_branch(dir: &Path) -> Option<String> {
    let mut git = dir.join(".git");
    if git.is_file() {
        // Worktree / submodule: "gitdir: <path>"
        let t = std::fs::read_to_string(&git).ok()?;
        git = PathBuf::from(t.trim().strip_prefix("gitdir:")?.trim());
    }
    let head = std::fs::read_to_string(git.join("HEAD")).ok()?;
    let head = head.trim();
    Some(match head.strip_prefix("ref: refs/heads/") {
        Some(b) => b.to_string(),
        None => head.chars().take(7).collect(),
    })
}

fn places(dir: &Path) -> Vec<String> {
    let rojo = std::fs::read_dir(dir).map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().ends_with(".project.json"))).unwrap_or(false);
    if !rojo {
        return Vec::new();
    }
    let rbxl = |d: &Path| -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("rbxl")))
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    };
    // `build/` holds the working places; a root .rbxl is often a copy of the published game,
    // which must not be opened by accident. Root files are offered only when build/ has none.
    let built = rbxl(&dir.join("build"));
    if built.is_empty() {
        rbxl(dir)
    } else {
        built
    }
}

fn project(dir: &Path) -> Project {
    let git = dir.join(".git").exists();
    Project {
        name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_string_lossy().into_owned()),
        path: dir.to_string_lossy().into_owned(),
        git,
        branch: if git { git_branch(dir) } else { None },
        vault: find_vault(dir).map(|p| p.to_string_lossy().into_owned()),
        places: places(dir),
    }
}

pub fn scan(s: &Settings) -> Vec<Project> {
    let skip = |p: &Path| p.file_name().is_some_and(|n| s.project_skip.contains(&n.to_string_lossy().to_lowercase()));
    let mut v = Vec::new();
    for root in &s.project_roots {
        let Ok(rd) = std::fs::read_dir(root) else { continue };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !skip(p)).collect();
        dirs.sort_by_key(|p| p.to_string_lossy().to_lowercase());
        for d in dirs {
            if d.join(".git").exists() || find_vault(&d).is_some() {
                v.push(project(&d));
            }
        }
    }
    for p in &s.projects {
        let d = Path::new(p);
        if d.is_dir() && !skip(d) {
            v.push(project(d));
        }
    }
    v
}

fn run(file: &str, params: &str, dir: &str) -> bool {
    unsafe {
        let (f, p, d) = (HSTRING::from(file), HSTRING::from(params), HSTRING::from(dir));
        let r = ShellExecuteW(None, w!("open"), &f, &p, &d, SW_SHOWNORMAL);
        let ok = r.0 as isize > 32;
        if !ok {
            log(&format!("workflow: failed to run {file} {params}"));
        }
        ok
    }
}

fn wt_available() -> bool {
    std::env::var_os("LOCALAPPDATA").is_some_and(|l| Path::new(&l).join("Microsoft\\WindowsApps\\wt.exe").exists())
}

/// Windows Terminal's default profile GUID (from its settings.json), so a new window gets that
/// profile's icon and look (e.g. PowerShell 7) instead of a bare command line.
fn wt_default_profile() -> Option<String> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let pkgs = Path::new(&local).join("Packages");
    for e in std::fs::read_dir(pkgs).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("Microsoft.WindowsTerminal") {
            continue;
        }
        let text = std::fs::read_to_string(e.path().join("LocalState\\settings.json")).ok()?;
        let g = super::winfind::json_str(&text, "defaultProfile")?;
        if g.starts_with('{') && g.ends_with('}') && g.len() == 38 {
            return Some(g);
        }
    }
    None
}

/// A PowerShell 7 window in the project running `script` (`;`-separated statements).
pub fn open_pwsh(p: &Project, script: &str) {
    if wt_available() {
        // In wt's command line `;` separates wt commands: escape it.
        let s = script.replace(';', "\\;");
        let prof = wt_default_profile().map(|g| format!("-p \"{g}\" ")).unwrap_or_default();
        let args = if s.is_empty() {
            format!("-w new {prof}-d \"{}\" pwsh -NoExit", p.path)
        } else {
            format!("-w new {prof}-d \"{}\" pwsh -NoExit -Command \"{s}\"", p.path)
        };
        if run("wt.exe", &args, &p.path) {
            return;
        }
    }
    let args = if script.is_empty() { "-NoExit".to_string() } else { format!("-NoExit -Command \"{script}\"") };
    if !run("pwsh.exe", &args, &p.path) {
        run("powershell.exe", &args, &p.path);
    }
}

/// Open a project: the local extension's way if there is one, else a terminal in it.
pub fn open(p: &Project, s: &Settings) {
    if !super::ext::open_project(p, s) {
        open_terminal(p);
    }
}

pub fn open_terminal(p: &Project) {
    open_pwsh(p, "");
}

fn percent(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

pub fn open_vault(vault: &str) {
    crate::system::shell::shell_open(&format!("obsidian://open?path={}", percent(vault)), None);
}

/// A Markdown note: in Obsidian when it lives inside a vault, otherwise with its default app.
pub fn open_note(file: &str) {
    let inside_vault = Path::new(file).ancestors().skip(1).any(is_vault);
    if inside_vault {
        crate::system::shell::shell_open(&format!("obsidian://open?path={}", percent(file)), None);
    } else {
        crate::system::shell::shell_open(file, None);
    }
}

#[cfg(test)]
mod tests {
    /// Prints the Projects menu for the real workflow.ini: `cargo test -- --ignored --nocapture projects_real`
    #[test]
    #[ignore]
    fn projects_real() {
        let s = super::Settings::load();
        for p in super::scan(&s) {
            println!("{:<22} branch={:<14} vault={:?} places={:?}", p.name, p.branch.as_deref().unwrap_or("-"), p.vault, p.places);
        }
    }
}
