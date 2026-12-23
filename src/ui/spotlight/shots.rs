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

/// `aroot --spotlight-render <dir> [query...]`: draw Spotlight into PNGs without any window
/// (light and dark), and the timings into spotlight-render.txt. Always drawn: the empty field
/// (categories), the Applications grid, a question (no panel, the inline hint " — Ask …"), a
/// query without a match (no asker: nothing under the field), the answer card waiting (pill),
/// answered, and with a long answer (scrolls), and the field -> pill collapse at a few moments
/// (spotlight-morph-<ms>-<theme>.png). Then each query with real results (the inline top hit
/// shows in the field). A query may start with `apps:`, `files:`, `actions:` or `clip:` (a
/// filter, like Ctrl+1…4) and end with ` #actions` (the selected result's action list).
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
    // As `open` does (AROOT_TEXT_SCALE tries a size).
    let s = s * crate::ui::textsize::zoom(s, crate::ui::textsize::size(&crate::ui::textsize::monitor_at(POINT { x: 0, y: 0 })), (821.0, 560.0));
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
                                ("Tiles", '\u{ECA5}'),
                                ("FolderClosed", '\u{E8B7}'),
                                ("Lightning", '\u{E945}'),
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
    // A sample asker label and answer (the render has no extension).
    const LABEL: &str = "Helper";
    const QUESTION: &str = "how do I pin apps?";
    const BODY: &str = "Open the app, then right-click its icon in the Dock and choose Options > Keep in Dock. \
        To pin an app that is not running, drag it from Spotlight's Applications grid onto the Dock.\n\n\
        Pinned apps keep their place when you restart.";
    const LONG: &str = "Pinning works the same way for every app.\n\n\
        - Running apps: right-click the icon in the Dock, Options > Keep in Dock.\n\
        - Apps that are not running: open Spotlight, press Ctrl+1 for Applications and drag the icon onto the Dock.\n\
        - Folders and files: drag them to the right of the separator, next to the Trash.\n\
        - To remove an app, drag it out of the Dock until 'Remove' shows, then let go.\n\n\
        The order is yours: drag icons left or right and the others make room. Pinned items keep their place \
        across restarts and updates, and the Dock remembers them per display when it moves.\n\n\
        If an icon looks wrong after an app update, quit the app and open it again; the Dock reads the icon \
        once more. Settings > Dock lists every pinned item and can reset the Dock to its defaults.";
    struct Run {
        name: String,
        q: String,
        filter: Filter,
        acts: bool,
        label: bool,
        /// The pill / answer card: (status, body, done), and how long ago the field collapsed
        /// (ms; the card's size follows the same curves as on screen).
        card: Option<(&'static str, &'static str, bool)>,
        at_ms: u32,
        /// The body's lines this long after the first one started fading in (None = settled).
        lines_ms: Option<u32>,
        /// Text typed into the card's reply field.
        reply: Option<&'static str>,
        expanded: bool,
        /// The empty field's late category plate is up (false: the first moments after opening).
        plate: bool,
    }
    let run = |name: &str, q: &str, filter, label, card| Run { name: name.into(), q: q.into(), filter, acts: false, label, card, at_ms: 2000, lines_ms: None, reply: None, expanded: false, plate: true };
    let morph = |ms: u32| Run { name: format!("morph-{ms:03}ms"), q: QUESTION.into(), filter: Filter::All, acts: false, label: true, card: Some(("", "", false)), at_ms: ms, lines_ms: None, reply: None, expanded: false, plate: true };
    // The status words blurring in one at a time (ms after the collapse).
    let words = |ms: u32| Run { name: format!("words-{ms:03}ms"), card: Some(("Looking into it", "", false)), at_ms: ms, ..run("", QUESTION, Filter::All, true, None) };
    let mut runs = vec![
        Run { plate: false, ..run("empty-opening", "", Filter::All, false, None) },
        run("empty", "", Filter::All, false, None),
        run("apps-grid", "", Filter::Apps, false, None),
        run("ask", QUESTION, Filter::All, true, None),
        run("answer-pill", QUESTION, Filter::All, true, Some(("Looking into it", "", false))),
        run("answer-card", QUESTION, Filter::All, true, Some(("Answered", BODY, true))),
        run("answer-long", QUESTION, Filter::All, true, Some(("Answered", LONG, true))),
        Run { lines_ms: Some(90), ..run("answer-lines-090ms", QUESTION, Filter::All, true, Some(("Answered", LONG, true))) },
        Run { reply: Some("and how do I unpin one?"), ..run("answer-reply", QUESTION, Filter::All, true, Some(("Answered", BODY, true))) },
        Run { expanded: true, ..run("answer-expanded", QUESTION, Filter::All, true, Some(("Answered", LONG, true))) },
        run("no-match", "qzxv flarbo", Filter::All, false, None),
        run("status-pill", "report", Filter::All, false, Some(("Searching files", "", false))),
    ];
    for ms in [0, 33, 67, 100, 167, 200, 300] {
        runs.push(morph(ms));
    }
    for ms in [300, 400, 550] {
        runs.push(words(ms));
    }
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
        runs.push(Run { name: format!("q{:02}", i + 1), q, filter, acts, ..run("", "", Filter::All, false, None) });
    }
    let mut sections_for = HashMap::new();
    for r in &runs {
        if r.q.is_empty() && r.filter == Filter::All {
            continue;
        }
        let (secs, line) = search::search_now(&r.q, r.filter, &cat, &wins);
        report.push(format!("{}: {line}", r.name));
        sections_for.insert(r.name.clone(), secs);
    }
    for dark in [false, true] {
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        let Ok(mut v) = View::new(pal, s) else {
            report.push("render: Direct2D unavailable".into());
            break;
        };
        for r in &runs {
            v.text = r.q.clone();
            v.filter = r.filter;
            v.ask_label = r.label.then(|| LABEL.to_string());
            let n = v.text.encode_utf16().count() as u32;
            v.sel = (n, n);
            v.caret = n;
            v.caret_on = true;
            v.scroll = 0.0;
            v.acts = None;
            v.card = None;
            v.set_sections(match sections_for.get(&r.name) {
                Some(secs) => secs.iter().map(|sec| Section { title: sec.title.clone(), hits: sec.hits.clone() }).collect(),
                None => Vec::new(),
            });
            v.selected = if v.text.trim().is_empty() && v.filter == Filter::All { None } else { v.default_sel() };
            if r.acts {
                if let Some(h) = v.selected.and_then(|i| v.hit(i).cloned()) {
                    let rows = actions(&h);
                    v.acts = Some((h, rows, 0));
                }
            }
            let max_list = if v.grid { 4.6 * CELL_H * s } else { (MAX_ROWS * ROW_H + 2.0 * HEADER_H) * s };
            if let Some((status, body, done)) = r.card {
                let at = std::time::Duration::from_millis(r.at_ms as u64);
                let mut c = Card::new(1, &r.q);
                c.born = Instant::now().checked_sub(at).unwrap_or_else(Instant::now);
                c.status = status.into();
                c.body = body.into();
                c.done = done;
                c.expanded = r.expanded;
                // The lines settled long ago, or fading in one after another since `lines_ms`.
                let now = Instant::now();
                let ago = |ms: f32| now.checked_sub(std::time::Duration::from_secs_f32(ms.max(0.0) / 1000.0)).unwrap_or(now);
                let births: Vec<Instant> = match r.lines_ms {
                    None => vec![ago(5000.0); 256],
                    Some(ms) => (0..256).map(|i| if (i as f32 * LINE_STAGGER * 1000.0) <= ms as f32 { ago(ms as f32 - i as f32 * LINE_STAGGER * 1000.0) } else { now + std::time::Duration::from_secs(5) }).collect(),
                };
                c.lines.replace(births);
                v.card = Some(c);
                let to = v.card_target(max_list + v.panel_top());
                // The collapse from the field at `at_ms` (the spring `frame` runs).
                let p = spring_at(COLLAPSE_W, at.as_secs_f32());
                let (fw, fh) = (v.field_w(), v.field_h());
                if let Some(c) = &mut v.card {
                    (c.w, c.h) = if body.is_empty() { (fw + (to.0 - fw) * p, fh + (to.1 - fh) * p) } else { to };
                    c.from = (fw, fh);
                    c.to = to;
                }
            }
            v.h = if r.plate { v.target_h(max_list) } else { 0.0 };
            v.reply = r.reply.map(str::to_string).or_else(|| v.card.as_ref().filter(|c| !c.body.is_empty()).map(|_| String::new()));
            if let Some(t) = &v.reply {
                let n = t.encode_utf16().count() as u32;
                v.sel = (n, n);
                v.caret = n;
            }
            let m = v.margin;
            let _ = v.surf.resize((v.w + 2.0 * m) as i32, (v.total_h(v.under_h()) + 2.0 * m).ceil() as i32);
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
                let key = View::icon_key(&src, px);
                if !v.bitmaps.contains_key(&key) {
                    let b = icons::load_fit(&src, px, View::icon_fit(&src)).and_then(|p| v.icon_bitmap(&rt, &src, &p, px));
                    v.bitmaps.insert(key, b);
                }
            }
            v.fit_scroll();
            let theme = if dark { "dark" } else { "light" };
            v.render(1.0, true);
            v.card = None;
            v.reply = None;
            let path = dir.join(format!("spotlight-{}-{theme}.png", r.name));
            let what = format!("{:?} {:?}{}{}", r.q, r.filter, if r.acts { " + actions" } else { "" }, if r.card.is_some() { " + answer card" } else { "" });
            match v.surf.save_png(&path) {
                Ok(()) => report.push(format!("wrote {} ({what})", path.display())),
                Err(e) => report.push(format!("failed {}: {e}", path.display())),
            }
        }
    }
    let text = report.join("\n");
    let _ = std::fs::write(dir.join("spotlight-render.txt"), text);
}
