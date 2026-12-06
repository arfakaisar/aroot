//! Off-screen renders (`--spotlight-render`): no window, real results, timings.

use super::*;

/// Open app windows for the render check (titles + exe names from a Toolhelp snapshot; no
/// handles are opened, no messages sent).
pub(super) fn render_windows() -> Vec<WinEntry> {
    let mut procs = crate::system::sysinfo::ProcCache::default();
    crate::system::sysinfo::enum_app_windows()
        .into_iter()
        .map(|h| {
            let app = procs.name(crate::system::sysinfo::window_pid(h)).unwrap_or_default();
            let app = app.strip_suffix(".exe").unwrap_or(&app).to_string();
            WinEntry { hwnd: h.0 as isize, title: crate::system::sysinfo::window_title(h), app, icon: String::new() }
        })
        .collect()
}

/// `aroot --spotlight-render <dir> [query...]`: draw Spotlight (empty field, each query with
/// real results, a calculation; light and dark) into PNGs without any window, and the timings
/// into spotlight-render.txt. A query may start with `apps:`, `files:`, `actions:` or `clip:`
/// (a filter, like Ctrl+1…4) and end with ` #actions` (the selected result's action list).
pub fn render_png(dir: &std::path::Path, queries: &[String]) {
    let _ = std::fs::create_dir_all(dir);
    // Defaults, not Config::load(): that rewrites the running instance's config.ini.
    let cfg = crate::config::Config::default();
    let s = unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = windows::Win32::UI::HiDpi::GetDpiForMonitor(hm, windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        dx as f32 / 96.0
    };
    let mut report = Vec::new();
    let t = Instant::now();
    let cat = search::build_catalog();
    report.push(format!("catalog: {} apps, {} projects in {:.0} ms", cat.apps.len(), cat.projects.len(), t.elapsed().as_secs_f32() * 1000.0));
    let wins = render_windows();
    report.push(format!("open windows: {}", wins.len()));
    // Every glyph we draw must exist in the icon font (no tofu boxes).
    unsafe {
        let mut missing = Vec::new();
        if let Ok(g) = Gfx::new() {
            let mut coll = None;
            if g.dw.GetSystemFontCollection(&mut coll, false).is_ok() {
                if let Some(c) = coll {
                    let (mut idx, mut ok) = (0u32, BOOL(0));
                    if c.FindFamilyName(g.icon_font, &mut idx, &mut ok).is_ok() && ok.as_bool() {
                        if let Ok(font) = c.GetFontFamily(idx).and_then(|f| f.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL)) {
                            let extra = [
                                ("Magnifier", '\u{E721}'),
                                ("Calculator", '\u{E8EF}'),
                                ("Globe", '\u{E774}'),
                                ("Convert", '\u{E8AB}'),
                                ("Developer", '\u{E943}'),
                                ("Terminal", '\u{E756}'),
                                ("Clipboard", '\u{E8C8}'),
                                ("Image", '\u{E91B}'),
                                ("Window", '\u{E737}'),
                                ("Admin", '\u{E7EF}'),
                                ("Folder", '\u{E838}'),
                                ("Open", '\u{E8A7}'),
                                ("Close", '\u{E711}'),
                                ("OpenWith", '\u{E7AC}'),
                                ("Properties", '\u{E946}'),
                                ("Vault", '\u{E8F1}'),
                                ("Run", '\u{E768}'),
                                ("Paste", '\u{E77F}'),
                            ];
                            for (n, ch) in search::glyphs().into_iter().chain(extra) {
                                if !font.HasCharacter(ch as u32).map(|b| b.as_bool()).unwrap_or(false) {
                                    missing.push(format!("{n} U+{:04X}", ch as u32));
                                }
                            }
                        }
                    }
                }
            }
        }
        report.push(format!("glyphs missing from the icon font: {}", if missing.is_empty() { "none".into() } else { missing.join(", ") }));
    }
    // Is the default shortcut free? (held for an instant on this thread, then released)
    unsafe {
        let free = RegisterHotKey(None, HOTKEY_ID, MOD_CONTROL | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok();
        if free {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
        report.push(format!("hotkey ctrl+space: {}", if free { "free" } else { "taken by another app" }));
    }
    // (file name, field text, filter, show actions)
    let mut runs: Vec<(String, String, Filter, bool)> = vec![("empty".into(), String::new(), Filter::All, false)];
    for (i, q) in queries.iter().enumerate() {
        let mut q = q.clone();
        let acts = q.ends_with(" #actions");
        if acts {
            q.truncate(q.len() - " #actions".len());
        }
        let mut filter = Filter::All;
        for (p, f) in [("apps:", Filter::Apps), ("files:", Filter::Files), ("actions:", Filter::Actions), ("clip:", Filter::Clipboard)] {
            if let Some(rest) = q.strip_prefix(p) {
                filter = f;
                q = rest.to_string();
            }
        }
        runs.push((format!("q{:02}", i + 1), q, filter, acts));
    }
    let mut sections_for = HashMap::new();
    for (name, q, f, _) in &runs {
        if q.is_empty() && *f == Filter::All {
            continue;
        }
        let (secs, line) = search::search_now(q, *f, &cat, &wins);
        report.push(format!("{name}: {line}"));
        sections_for.insert(name.clone(), secs);
    }
    for dark in [false, true] {
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let Ok(mut v) = View::new(pal, s) else {
            report.push("render: Direct2D unavailable".into());
            break;
        };
        for (name, q, f, acts) in &runs {
            v.text = q.clone();
            v.filter = *f;
            let n = v.text.encode_utf16().count() as u32;
            v.sel = (n, n);
            v.caret = n;
            v.caret_on = true;
            v.scroll = 0.0;
            v.acts = None;
            v.set_sections(match sections_for.get(name) {
                Some(secs) => secs.iter().map(|sec| Section { title: sec.title.clone(), hits: sec.hits.clone() }).collect(),
                None => Vec::new(),
            });
            v.selected = v.first_hit();
            if *acts {
                if let Some(h) = v.selected.and_then(|i| v.hit(i).cloned()) {
                    let rows = actions(&h);
                    v.acts = Some((h, rows, 0));
                }
            }
            let max_list = (MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s;
            v.h = v.target_h(max_list);
            let m = v.margin;
            let _ = v.surf.resize((v.w + 2.0 * m) as i32, (v.h + 2.0 * m).ceil() as i32);
            // Icons, synchronously (the window loads them on worker threads).
            let rt: ID2D1RenderTarget = (*v.surf.rt).clone();
            let px = v.icon_px();
            let srcs: Vec<String> = v
                .rows
                .iter()
                .filter_map(|r| match &r.line {
                    Line::Hit(Hit { icon: Icon::Shell(src), .. }) => Some(src.clone()),
                    _ => None,
                })
                .collect();
            for src in srcs {
                if let std::collections::hash_map::Entry::Vacant(e) = v.bitmaps.entry(src) {
                    let b = icons::load(e.key(), px).and_then(|p| icons::to_bitmap(&rt, &p));
                    e.insert(b);
                }
            }
            v.fit_scroll();
            let theme = if dark { "dark" } else { "light" };
            v.render(1.0, true);
            let path = dir.join(format!("spotlight-{name}-{theme}.png"));
            match v.surf.save_png(&path) {
                Ok(()) => report.push(format!("wrote {} ({q:?} {f:?}{})", path.display(), if *acts { " + actions" } else { "" })),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
    }
    let text = report.join("\n");
    let _ = std::fs::write(dir.join("spotlight-render.txt"), text);
}
