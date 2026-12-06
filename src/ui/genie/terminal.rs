//! Windows Terminal's own opacity (its thumbnail renders it solid), read from its settings.json.

use crate::system::json;

/// Windows Terminal's window opacity from its settings.json: the default profile's `opacity`
/// (0–100), falling back to `profiles.defaults`; acrylic without an explicit opacity = its legacy
/// `acrylicOpacity` or 50 %. `unfocusedAppearance` is a nested object and so never read.
/// Also whether it is acrylic: `(opacity, acrylic)`.
pub(super) fn terminal_settings_look(s: &str) -> Option<(f32, bool)> {
    let root = json::parse(s).ok()?;
    let (defaults, list) = match root.get("profiles") {
        Some(p) if p.obj().is_some() => (p.get("defaults"), p.get("list").and_then(json::Value::arr)),
        Some(p) => (None, p.arr()),
        None => (None, None),
    };
    let guid = root.get("defaultProfile").and_then(json::Value::str);
    let profile = guid.and_then(|g| list?.iter().find(|p| p.get("guid").and_then(json::Value::str).is_some_and(|v| v.eq_ignore_ascii_case(g))));
    let get = |k: &str| profile.and_then(|p| p.get(k)).or_else(|| defaults.and_then(|d| d.get(k)));
    let acrylic = get("useAcrylic").and_then(json::Value::bool).unwrap_or(false);
    let o = match get("opacity").and_then(json::Value::num) {
        Some(v) if v < 100.0 => Some(v / 100.0),
        Some(_) => None,
        None if acrylic => Some(get("acrylicOpacity").and_then(json::Value::num).unwrap_or(0.5)),
        None => None,
    };
    o.map(|o| ((o as f32).clamp(0.05, 1.0), acrylic))
}

/// Last parsed Terminal settings: (file, modified time, (opacity, acrylic)).
pub(super) type TermCache = Option<(std::path::PathBuf, Option<std::time::SystemTime>, Option<(f32, bool)>)>;

pub(super) fn terminal_opacity(cache: &mut TermCache) -> Option<(f32, bool)> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    for rel in [
        r"Packages\Microsoft.WindowsTerminal_8wekyb3d8bbwe\LocalState\settings.json",
        r"Packages\Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe\LocalState\settings.json",
        r"Microsoft\Windows Terminal\settings.json",
    ] {
        let path = std::path::Path::new(&base).join(rel);
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let mtime = meta.modified().ok();
        if let Some((p, t, v)) = cache {
            if *p == path && *t == mtime {
                return *v;
            }
        }
        let v = std::fs::read_to_string(&path).ok().and_then(|s| terminal_settings_look(&s));
        *cache = Some((path, mtime, v));
        return v;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_settings() {
        let s = r#"
        // comment
        {
            "defaultProfile": "{B}",
            "profiles": {
                "defaults": { "opacity": 90, "unfocusedAppearance": { "opacity": 10 }, },
                "list": [
                    { "guid": "{a}", "opacity": 20 },
                    /* block */ { "guid": "{b}", "useAcrylic": true, "opacity": 70 },
                ],
            },
            "schemes": [ { "name": "x", "opacity": 5 } ]
        }"#;
        assert_eq!(terminal_settings_look(s), Some((0.7, true)));
        let d = r#"{ "defaultProfile": "{c}", "profiles": { "defaults": { "opacity": 80 }, "list": [] } }"#;
        assert_eq!(terminal_settings_look(d), Some((0.8, false)));
        let a = r#"{ "defaultProfile": "{c}", "profiles": { "defaults": { "useAcrylic": true } } }"#;
        assert_eq!(terminal_settings_look(a), Some((0.5, true)));
        let n = r#"{ "profiles": { "defaults": { "unfocusedAppearance": { "opacity": 30 } } } }"#;
        assert_eq!(terminal_settings_look(n), None);
        // Old format: `profiles` is the list itself.
        let l = r#"{ "defaultProfile": "{x}", "profiles": [ { "guid": "{X}", "opacity": 40 } ] }"#;
        assert_eq!(terminal_settings_look(l), Some((0.4, false)));
        // A broken file: no opacity, no panic.
        assert_eq!(terminal_settings_look(r#"{ "profiles": { "defaults": { "opacity": 50 "#), None);
    }
}
