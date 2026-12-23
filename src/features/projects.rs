//! Projects menu: scan project folders, then open a terminal there, the vault, a Studio place,
//! or Explorer. Folders are read only when the menu opens.

use std::path::{Path, PathBuf};

use super::settings::Settings;
use crate::system::quick::url_encode as percent;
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

/// A project from its folder; `vault` when already looked up.
fn project(dir: &Path, vault: Option<Option<PathBuf>>) -> Project {
    let git = dir.join(".git").exists();
    let vault = vault.unwrap_or_else(|| find_vault(dir));
    Project {
        name: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| dir.to_string_lossy().into_owned()),
        path: dir.to_string_lossy().into_owned(),
        git,
        branch: if git { git_branch(dir) } else { None },
        vault: vault.map(|p| p.to_string_lossy().into_owned()),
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
            if d.join(".git").exists() {
                v.push(project(&d, None));
            } else if let Some(vault) = find_vault(&d) {
                v.push(project(&d, Some(Some(vault))));
            }
        }
    }
    for p in &s.projects {
        let d = Path::new(p);
        if d.is_dir() && !skip(d) {
            v.push(project(d, None));
        }
    }
    v
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The last scan, reused while nothing it depends on changed: the settings, the modification
/// times of the roots (a project folder added or removed) and of each project folder (a vault
/// or `.git` added). Branches are read again every time (one small file each).
#[derive(Default)]
pub struct Cache {
    key: Vec<(String, Option<std::time::SystemTime>)>,
    projects: Vec<Project>,
}

impl Cache {
    fn key_of(s: &Settings, projects: &[Project]) -> Vec<(String, Option<std::time::SystemTime>)> {
        let mut k: Vec<(String, Option<std::time::SystemTime>)> = Vec::new();
        k.extend(s.project_roots.iter().map(|r| (format!("root:{r}"), mtime(Path::new(r)))));
        k.extend(s.projects.iter().map(|p| (format!("project:{p}"), mtime(Path::new(p)))));
        k.extend(s.project_skip.iter().map(|p| (format!("skip:{p}"), None)));
        for p in projects {
            let dir = Path::new(&p.path);
            k.push((p.path.clone(), mtime(dir)));
            // Places live in build/ (a new .rbxl there doesn't touch the project folder).
            k.push((format!("{}\\build", p.path), mtime(&dir.join("build"))));
        }
        k
    }

    pub fn scan(&mut self, s: &Settings) -> Vec<Project> {
        let key = Cache::key_of(s, &self.projects);
        if key != self.key || self.key.is_empty() {
            self.projects = scan(s);
            self.key = Cache::key_of(s, &self.projects);
        } else {
            for p in self.projects.iter_mut().filter(|p| p.git) {
                p.branch = git_branch(Path::new(&p.path));
            }
        }
        self.projects.clone()
    }
}

/// On the opening worker (`open_pwsh`).
fn run(file: &str, params: &str, dir: &str) -> bool {
    let ok = crate::system::shell::execute(file, Some(params), Some(std::ffi::OsStr::new(dir)), true);
    if !ok {
        log(&format!("workflow: failed to run {file} {params}"));
    }
    ok
}

fn wt_available() -> bool {
    std::env::var_os("LOCALAPPDATA").is_some_and(|l| Path::new(&l).join("Microsoft\\WindowsApps\\wt.exe").exists())
}

/// Windows Terminal's default profile GUID (from its settings.json), so a new window gets that
/// profile's icon and look (e.g. PowerShell 7) instead of a bare command line.
fn wt_default_profile() -> Option<String> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let pkgs = Path::new(&local).join("Packages");
    // Stable, Preview and Canary each have their own package: the first one with a profile wins
    // (stable first: it has the shortest name).
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(pkgs)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("Microsoft.WindowsTerminal"))
        .map(|e| e.path())
        .collect();
    dirs.sort_by_key(|d| (d.as_os_str().len(), d.clone()));
    dirs.iter().find_map(|d| {
        let text = std::fs::read_to_string(d.join("LocalState\\settings.json")).ok()?;
        let g = super::winfind::json_str(&text, "defaultProfile")?;
        (g.starts_with('{') && g.ends_with('}') && g.len() == 38).then_some(g)
    })
}

/// A PowerShell window (7 if it is installed) in the project running `script` (`;`-separated statements). On a
/// worker: the project folder may be on a network drive.
pub fn open_pwsh(p: &Project, script: &str) {
    let (path, script) = (p.path.clone(), script.to_string());
    let started = crate::system::spawn_com("aroot-open", true, move || open_pwsh_now(&path, &script));
    if let Err(e) = started {
        log(&format!("workflow: cannot start a thread to open a terminal ({e})"));
    }
}

/// The PowerShell a terminal can start by name: 7 where it is installed, else Windows' own. For a
/// worker (`PATH` may lead to a network drive).
pub fn powershell() -> &'static str {
    if std::env::var_os("PATH").is_some_and(|p| on_path("pwsh.exe", &p)) {
        "pwsh"
    } else {
        "powershell"
    }
}

fn on_path(exe: &str, path: &std::ffi::OsStr) -> bool {
    // (The Store's version is an alias, which can't be opened like a file.)
    std::env::split_paths(path).any(|d| d.is_absolute() && std::fs::symlink_metadata(d.join(exe)).is_ok())
}

fn open_pwsh_now(path: &str, script: &str) {
    if wt_available() {
        // In wt's command line `;` separates wt commands: escape it.
        let s = script.replace(';', "\\;");
        let prof = wt_default_profile().map(|g| format!("-p \"{g}\" ")).unwrap_or_default();
        let ps = powershell();
        let args = if s.is_empty() {
            format!("-w new {prof}-d \"{path}\" {ps} -NoExit")
        } else {
            format!("-w new {prof}-d \"{path}\" {ps} -NoExit -Command \"{s}\"")
        };
        if run("wt.exe", &args, path) {
            return;
        }
    }
    let args = if script.is_empty() { "-NoExit".to_string() } else { format!("-NoExit -Command \"{script}\"") };
    if !run("pwsh.exe", &args, path) {
        run("powershell.exe", &args, path);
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

pub fn open_vault(vault: &str) {
    crate::system::shell::open_async(&format!("obsidian://open?path={}", percent(vault)), None);
}

/// This note lives inside an Obsidian vault.
pub fn in_vault(file: &str) -> bool {
    Path::new(file).ancestors().skip(1).any(is_vault)
}

/// A Markdown note: in Obsidian when it lives inside a vault, otherwise with its default app.
pub fn open_note(file: &str) {
    if in_vault(file) {
        crate::system::shell::open_async(&format!("obsidian://open?path={}", percent(file)), None);
    } else {
        crate::system::shell::open_async(file, None);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_program_is_found_on_the_path() {
        let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
        let path = std::ffi::OsString::from(format!("C:\\nowhere;;relative;{win}\\System32"));
        assert!(super::on_path("cmd.exe", &path));
        assert!(!super::on_path("no-such-shell.exe", &path));
        assert!(!super::on_path("cmd.exe", std::ffi::OsStr::new("")));
    }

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
