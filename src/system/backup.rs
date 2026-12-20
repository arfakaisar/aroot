//! What the backup files share (`look`, `toasts`, `tune`, `apptitle`, `shell::takeover`): how a
//! registry value is written down as JSON, and how such a file is read and saved. Each format
//! stays its owner's (`backup_fixtures` holds one of each as they are on users' disks).
//!
//! A file that is there but can't be read is an error, never "nothing saved": writing a new
//! backup over it would lose the only copy of what Windows had before Aroot.

use std::path::{Path, PathBuf};

use crate::system::json::{self, Value};
use crate::system::reg::{Data, Entry};

// ---------------------------------------------------------------- text

/// `s` as the inside of a JSON string.
pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

/// A plain list of values: `{"version":1,"values":[{"key","name","type","data"}, ...]}` with type
/// `dword` (number), `sz` / `expand_sz` (string), `binary` (hex string), `reg<N>` (any other
/// registry type N, hex string) or `none` (no data).
pub fn render_values(entries: &[Entry]) -> String {
    format!("{{\n  \"version\": 1,\n  \"values\": [\n{}  ]\n}}\n", render_entries(entries))
}

pub fn parse_values(text: &str) -> Option<Vec<Entry>> {
    parse_entries(&json::parse(text).ok()?, "values")
}

/// An array's lines (one entry per line, 4 spaces in).
pub fn render_entries(entries: &[Entry]) -> String {
    let hex = |b: &[u8]| format!("\"{}\"", b.iter().map(|x| format!("{x:02x}")).collect::<String>());
    let mut s = String::new();
    for (i, e) in entries.iter().enumerate() {
        let (ty, data) = match &e.data {
            Data::None => ("none".to_string(), "null".to_string()),
            Data::Dword(v) => ("dword".to_string(), v.to_string()),
            Data::Sz(t) => ("sz".to_string(), format!("\"{}\"", esc(t))),
            Data::ExpandSz(t) => ("expand_sz".to_string(), format!("\"{}\"", esc(t))),
            Data::Binary(b) => ("binary".to_string(), hex(b)),
            Data::Raw(t, b) => (format!("reg{t}"), hex(b)),
        };
        s.push_str(&format!("    {{\"key\": \"{}\", \"name\": \"{}\", \"type\": \"{ty}\", \"data\": {data}}}", esc(&e.key), esc(&e.name)));
        s.push_str(if i + 1 < entries.len() { ",\n" } else { "\n" });
    }
    s
}

/// The array of entries under `field` (None: missing, or one entry unreadable).
pub fn parse_entries(doc: &Value, field: &str) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    for v in doc.get(field)?.arr()? {
        let key = v.get("key")?.str()?.to_string();
        let name = v.get("name")?.str()?.to_string();
        let d = v.get("data");
        let data = match v.get("type")?.str()? {
            "none" => Data::None,
            "dword" => Data::Dword(d?.num()? as u32),
            "sz" => Data::Sz(d?.str()?.to_string()),
            "expand_sz" => Data::ExpandSz(d?.str()?.to_string()),
            "binary" => Data::Binary(unhex(d?.str()?)?),
            t => {
                let n: u32 = t.strip_prefix("reg")?.parse().ok()?;
                Data::Raw(n, unhex(d?.str()?)?)
            }
        };
        out.push(Entry { key, name, data });
    }
    Some(out)
}

fn unhex(h: &str) -> Option<Vec<u8>> {
    if !h.len().is_multiple_of(2) || !h.is_ascii() {
        return None;
    }
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect()
}

// ---------------------------------------------------------------- file

/// The backup at `path`: Ok(None) = there is none; Err = it can't be read (leave it alone).
pub fn load<T>(path: &Path, parse: impl FnOnce(&str) -> Option<T>) -> Result<Option<T>, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => parse(&t).map(Some).ok_or_else(|| format!("{} is unreadable; fix or remove it first", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Written beside it, then renamed over it: the old backup or the new one, never half a file.
/// The temporary file is a new one each time (an elevated run never writes through whatever an
/// old one is linked to).
pub fn save(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".aroot-tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let written = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    written.map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot save {}: {e}", path.display())
    })
}

/// Everything is restored: the backup goes (gone already is fine).
pub fn remove(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("cannot remove {}: {e}", path.display())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_unreadable_and_replaced() {
        let dir = std::env::temp_dir().join(format!("aroot-backup-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("sub").join("b.json");
        assert_eq!(load(&p, parse_values), Ok(None));
        // (The folder is made, and a temporary file left by a crash is no obstacle.)
        save(&p, &render_values(&[])).unwrap();
        std::fs::write(dir.join("sub").join("b.json.aroot-tmp"), "left over").unwrap();
        let e = vec![Entry { key: "K".into(), name: "n".into(), data: Data::Dword(1) }];
        save(&p, &render_values(&e)).unwrap();
        assert_eq!(load(&p, parse_values), Ok(Some(e)));
        assert_eq!(std::fs::read_dir(dir.join("sub")).unwrap().count(), 1, "no temporary file left");
        for bad in ["", "not json", "{\"version\":1}", "{\"version\":1,\"values\":[{\"key\":\"a\",\"name\":\"b\",\"type\":\"what\",\"data\":1}]}"] {
            std::fs::write(&p, bad).unwrap();
            assert!(load(&p, parse_values).is_err(), "{bad:?}");
        }
        assert!(remove(&p).is_ok() && !p.exists() && remove(&p).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
