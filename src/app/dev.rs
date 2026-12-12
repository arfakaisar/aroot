//! Developer and test tooling: `--menu`, `--menu-test`, `--tray-*`, `--menus-render` (nothing
//! here is needed by a user).

use super::*;

/// A menu's items, anchor, up, center and context.
type MenuSpec = (Vec<MenuItem>, (i32, i32), bool, bool, MenuCtx);

/// A menu named on the command line (`--menu`, `--menu-test`): a bar item, or the dock menu at
/// a dock-local point.
enum CliMenu {
    Bar(Seg),
    Dock(f32, f32),
}

/// `aroot --menus-render <dir> <exe|desktop|mirror-sample> [light|dark]`: build the menu bar and
/// every menu the given app gets, and save them as PNGs in `<dir>`, without showing a window,
/// touching the taskbar or the running instance. For checking menus by eye.
pub fn render_menus(out: &str, exe: &str, dark: bool) {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED);
    }
    let Ok(gfx) = Gfx::new() else { return };
    let pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
    // The DWM face simulated over a plain stand-in wallpaper (as `--cc-render`).
    crate::ui::gfx::set_sim_backdrop(Some(if dark { crate::ui::gfx::col(0.11, 0.13, 0.19, 1.0) } else { crate::ui::gfx::col(0.66, 0.74, 0.84, 1.0) }));
    let host = || GlassHost::new(None, HWND::default(), dark);
    let (Ok(root), Ok(sub)) = (Popup::new(&gfx, host(), HWND::default()), Popup::new(&gfx, host(), HWND::default())) else { return };
    let mut menu = Menu::new(root, sub);
    let mon = RECT { left: 0, top: 0, right: 1600, bottom: 1000 };
    let s = 1.0;
    let dir = std::path::Path::new(out);
    let _ = std::fs::create_dir_all(dir);

    // The app: a profile, the desktop, or a mirrored Win32 menu bar of our own (hidden) window.
    let mut sample = HWND::default();
    let (app, ctx, set) = match exe {
        "desktop" => {
            let ctx = appmenus::Ctx { keys: false, desktop: true };
            let set = appmenus::profile_set(appmenus::Profile::Finder, &ctx);
            ("File Explorer".to_string(), ctx, set)
        }
        "mirror-sample" => {
            sample = unsafe { sample_menu_window() };
            let ctx = appmenus::Ctx { keys: true, desktop: false };
            let set = appmenus::mirror_set(crate::system::winmenu::read(sample, None), true);
            ("Notepad++".to_string(), ctx, set)
        }
        e => {
            let class = if e.eq_ignore_ascii_case("explorer.exe") { "CabinetWClass" } else { "" };
            let ctx = appmenus::Ctx { keys: true, desktop: false };
            let set = match appmenus::profile_for(e, class) {
                Some(p) => appmenus::profile_set(p, &ctx),
                None => appmenus::fallback_set(&ctx),
            };
            (sysinfo::file_stem(e), ctx, set)
        }
    };
    let win = !ctx.desktop;
    let list = if win {
        vec![
            MenuItem::new(format!("{app} — Document"), CMD_WIN_BASE).mark(Mark::Check),
            MenuItem::new(format!("{app} — Notes"), CMD_WIN_BASE),
            MenuItem::new(format!("{app} — Minimized"), CMD_WIN_BASE).mark(Mark::Diamond),
        ]
    } else {
        Vec::new()
    };
    let app_items = app_menu(&app, true, win, set.settings.clone(), true);
    let mut all = vec![(app.clone(), app_items.clone())];
    let mut menus: Vec<(String, Vec<MenuItem>)> = Vec::new();
    for m in &set.menus {
        let items = match m.role {
            Role::Window => window_menu(win, ctx.keys, win, m.items.clone(), list.clone()),
            _ => m.items.clone(),
        };
        all.push((m.title.clone(), if m.role == Role::Window { window_menu(win, ctx.keys, win, m.items.clone(), Vec::new()) } else { items.clone() }));
        menus.push((m.title.clone(), items));
    }
    let pool = appmenus::search_pool(&all);
    let mut shots: Vec<(String, Vec<MenuItem>)> = vec![("00-app".into(), app_items)];
    for (k, (t, items)) in menus.iter().enumerate() {
        let items = if Some(t.as_str()) == set.menus.last().map(|m| m.title.as_str()) {
            vec![MenuItem::search_field(pool.clone(), items.clone())]
        } else {
            items.clone()
        };
        shots.push((format!("{:02}-{}", k + 1, t.to_lowercase().replace(' ', "-")), items));
    }
    // The Help search with something typed.
    let mut field = MenuItem::search_field(pool, Vec::new());
    field.label = "new".into();
    shots.push(("99-help-search".into(), vec![field]));
    for (name, items) in shots {
        let sub_row = items.iter().position(|i| i.has_sub());
        menu.snapshot(&gfx, &pal, items, (40, 40), false, false, mon, s, sub_row, false, &dir.join(&name));
    }

    // The bar itself.
    if let Ok(mut bar) = Bar::new(&gfx, host(), HWND::default()) {
        bar.configure(&gfx, RECT { left: 0, top: 0, right: 1440, bottom: 900 }, s, 24.0, "");
        bar.app_name = app;
        bar.titles = set.titles();
        bar.glass = true;
        bar.light_text = dark;
        bar.battery = Some((76, crate::ui::bar::Power::Battery));
        let _ = bar.snapshot(&gfx, &pal, &dir.join("bar.png"));
    }
    if !sample.is_invalid() {
        unsafe {
            let _ = DestroyWindow(sample);
        }
    }
}

/// A hidden window of our own with a Notepad++-like Win32 menu bar, to show what mirroring
/// does without touching another app.
pub(super) unsafe fn sample_menu_window() -> HWND {
    let Ok(h) = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("aroot mirror sample"), WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, None, None, None, None) else {
        return HWND::default();
    };
    let add = |m: HMENU, id: usize, t: &str, flags: MENU_ITEM_FLAGS| {
        let t = HSTRING::from(t);
        let _ = AppendMenuW(m, flags, id, &t);
    };
    let popup = |items: &[(&str, usize, MENU_ITEM_FLAGS)]| -> HMENU {
        let m = CreatePopupMenu().unwrap_or_default();
        for (t, id, f) in items {
            if t.is_empty() {
                let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
            } else {
                add(m, *id, t, *f);
            }
        }
        m
    };
    let s = MF_STRING;
    let recent = popup(&[("&1: C:\\notes\\todo.txt", 11, s), ("&2: C:\\src\\main.rs", 12, s)]);
    let file = popup(&[
        ("&New\tCtrl+N", 1, s),
        ("&Open...\tCtrl+O", 2, s),
        ("", 0, s),
        ("&Save\tCtrl+S", 3, s),
        ("Save &As...\tCtrl+Alt+S", 4, s),
        ("Save a Copy As...", 5, s | MF_GRAYED),
        ("", 0, s),
        ("&Print...\tCtrl+P", 6, s),
        ("", 0, s),
        ("E&xit\tAlt+F4", 7, s),
    ]);
    let _ = InsertMenuW(file, 3, MF_BYPOSITION | MF_POPUP, recent.0 as usize, w!("Recent &Files"));
    let edit = popup(&[("&Undo\tCtrl+Z", 21, s), ("&Redo\tCtrl+Y", 22, s | MF_GRAYED), ("", 0, s), ("Cu&t\tCtrl+X", 23, s), ("&Copy\tCtrl+C", 24, s), ("&Paste\tCtrl+V", 25, s)]);
    let view = popup(&[("Always on &Top", 31, s), ("&Word Wrap", 32, s | MF_CHECKED), ("Show &Symbol", 33, s)]);
    let plugins = popup(&[("Plugins &Admin...", 41, s), ("Open Plugins &Folder...", 42, s)]);
    let window = popup(&[("&Windows...", 51, s), ("Sort By &Name A to Z", 52, s)]);
    let help = popup(&[("&About Notepad++\tF1", 61, s), ("Notepad++ &Home", 62, s)]);
    let Ok(bar) = CreateMenu() else { return h };
    for (m, t) in [(file, "&File"), (edit, "&Edit"), (view, "&View"), (plugins, "&Plugins"), (window, "&Window"), (help, "&?")] {
        let t = HSTRING::from(t);
        let _ = AppendMenuW(bar, MF_POPUP, m.0 as usize, &t);
    }
    let _ = SetMenu(h, Some(bar));
    h
}

impl App {
    /// Which menu a CLI code names (see main.rs `menu_code`): a bar item, or a dock point
    /// (dock-local; 7 = the empty dock, 100 + i = item i).
    fn cli_menu(&self, code: usize) -> Option<CliMenu> {
        match code {
            k @ (0..=6 | 8..=10 | 40..=59) => self.bar_seg_for_code(k).map(CliMenu::Bar),
            7 => {
                let b = self.dock.rest_bounds();
                Some(CliMenu::Dock((b.right - self.dock.geo.ov_x - 6) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32))
            }
            k if k >= 100 && k - 100 < self.dock.items.len() => {
                let (ax, _) = self.dock.item_anchor(k - 100);
                let b = self.dock.rest_bounds();
                Some(CliMenu::Dock((ax - self.dock.geo.ov_x) as f32, ((b.top + b.bottom) / 2 - self.dock.geo.ov_y) as f32))
            }
            _ => None,
        }
    }

    /// Items, anchor, up, center and context of a menu by its CLI code.
    fn menu_spec(&mut self, code: usize) -> Option<MenuSpec> {
        match self.cli_menu(code)? {
            CliMenu::Bar(seg) => {
                let items = self.bar_seg_items(seg);
                Some((items, (self.bar_menu_x(seg), self.bar_menu_y()), false, false, MenuCtx::Bar(seg)))
            }
            CliMenu::Dock(x, y) => {
                let (items, anchor, ctx) = self.dock_menu_spec(x, y);
                Some((items, anchor, true, true, ctx))
            }
        }
    }

    pub(super) fn on_test(&mut self, op: usize, arg: isize) {
        let post = |h: HWND, msg: u32, x: f32, y: f32| unsafe {
            let lp = ((y as i32 as u32 & 0xFFFF) << 16) | (x as i32 as u32 & 0xFFFF);
            let _ = PostMessageW(Some(h), msg, WPARAM(if msg == WM_LBUTTONDOWN { 1 } else { 0 }), LPARAM(lp as isize));
        };
        match op {
            1 => {
                for (k, ic) in crate::system::tray::all_icons().iter().enumerate() {
                    log(&format!(
                        "tray[{k}] id={} name='{}' exe={} ver={} cb={:#x} owner={:?} uid={} hidden={} px={} promoted={} shown={}",
                        ic.id,
                        ic.name(),
                        ic.exe,
                        ic.version,
                        ic.callback,
                        ic.owner.0,
                        ic.uid,
                        ic.hidden,
                        ic.pixels.is_some(),
                        ic.promoted,
                        self.tray_shown(ic)
                    ));
                }
            }
            2..=4 => {
                let all = crate::system::tray::all_icons();
                if let Some(ic) = all.get(arg.max(0) as usize) {
                    let at = POINT { x: self.mon.right - 200, y: self.bar.as_ref().map(|b| b.y + b.h).unwrap_or(30) };
                    log(&format!("tray-test: {} '{}'", ["left", "right", "double"][op - 2], ic.name()));
                    match op {
                        2 => crate::system::tray::click(ic.id, false, at),
                        3 => crate::system::tray::click(ic.id, true, at),
                        _ => crate::system::tray::double_click(ic.id, at),
                    }
                }
            }
            5 => {
                let code = (arg >> 16) as usize;
                let row = ((arg >> 8) & 0xFF) as usize;
                let sub = (arg & 0xFF) as usize;
                self.test_dry = false;
                let Some((items, anchor, up, center, ctx)) = self.menu_spec(code) else {
                    log("menu-test: no such menu");
                    return;
                };
                self.close_menu(false);
                self.menu.hide_now();
                self.menu.peek = true;
                self.menu.offset_x = -30000;
                self.menu_ctx = Some(ctx);
                self.menu.show(&self.gfx, &self.pal, items, anchor, up, center, self.mon, self.scale);
                self.menu.peek = false;
                self.menu.offset_x = 0;
                self.test_dry = true;
                self.start_anim();
                let labels = self.menu.labels(Which::Root);
                log(&format!("menu-test: menu {code} rows {labels:?}"));
                let Some((x, y)) = self.menu.row_center(Which::Root, row) else {
                    log("menu-test: no such row");
                    // The off-screen menu goes, and nothing stays a dry run.
                    self.close_menu(false);
                    return;
                };
                let h = self.menu.root.fg;
                post(h, WM_MOUSEMOVE, x, y);
                if sub > 0 {
                    // After the move has opened the submenu: click its row (op 6).
                    unsafe {
                        let _ = PostMessageW(Some(self.dock.fg), WM_APP_TEST, WPARAM(6), LPARAM((sub - 1) as isize));
                    }
                } else {
                    post(h, WM_LBUTTONDOWN, x, y);
                    post(h, WM_LBUTTONUP, x, y);
                }
            }
            7 => {
                // Restore a minimized window through the genie, as its dock icon would (tests).
                let h = HWND(arg as *mut _);
                if !self.restore_with_genie(h) {
                    log("genie-test: no restore genie for that window");
                    self.activate(h);
                }
            }
            6 => {
                let labels = self.menu.labels(Which::Sub);
                log(&format!("menu-test: submenu rows {labels:?}"));
                match self.menu.row_center(Which::Sub, arg.max(0) as usize) {
                    Some((x, y)) if self.menu.sub.open => {
                        let h = self.menu.sub.fg;
                        post(h, WM_MOUSEMOVE, x, y);
                        post(h, WM_LBUTTONDOWN, x, y);
                        post(h, WM_LBUTTONUP, x, y);
                    }
                    _ => {
                        log("menu-test: submenu not open / no such row");
                        self.close_menu(false);
                    }
                }
            }
            8 => {
                // Where a window's dock icon rests (demo scripts point at it).
                let r = self.genie_target(HWND(arg as *mut _));
                let b = self.dock.rest_bounds();
                log(&format!("dock-test: icon {} {} {} {} dock {} {} {} {}", r.left, r.top, r.right, r.bottom, b.left, b.top, b.right, b.bottom));
                if let Some(bar) = &self.bar {
                    log(&format!("dock-test: bar y {}..{} {}", bar.y, bar.y + bar.h, bar.seg_list()));
                }
            }
            _ => {}
        }
    }

    /// `aroot --menu <name> [row] [--peek] [--shot] [--alt]` (WM_APP_MENU): wParam = which menu,
    /// lParam = 1 + row whose submenu to open, high word = flags.
    pub(super) fn on_cli_menu(&mut self, wp: usize, lp: isize) {
        // High word of lParam: bit 0 = peek (show without the focus, close after 2 s),
        // bit 1 = shot (render to %APPDATA%root\shots only), bit 2 = with Alt held.
        let peek = (lp >> 16) & 1 == 1;
        let shot = (lp >> 17) & 1 == 1;
        let alt = (lp >> 18) & 1 == 1;
        let lp = lp & 0xFFFF;
        if shot && wp == 11 && !self.strip.open {
            let icons = self.strip_icons();
            let (right, top) = self.strip_place();
            self.strip.show(&self.gfx, &self.pal, icons, right, top, self.mon, self.scale, false);
            let dir = crate::config::dir().join("shots");
            let _ = std::fs::create_dir_all(&dir);
            let (x, y) = self.strip.snapshot(&self.gfx, &self.pal, &dir.join("root.png"));
            let _ = std::fs::remove_file(dir.join("sub.png"));
            let _ = std::fs::write(dir.join("layout.txt"), format!("root {x} {y}
"));
            return;
        }
        if shot && (20..=24).contains(&wp) {
            use crate::ui::settings::{Pane, Settings};
            let pane = [Pane::General, Pane::Dock, Pane::MenuBar, Pane::Games, Pane::Widgets][wp - 20];
            if self.settings.is_none() {
                if let Ok(mut st) = Settings::open(&self.gfx, pane, self.mon, self.scale, self.pal.dark) {
                    let extra = crate::ui::settings::Extra { autostart: shell::autostart_enabled() };
                    st.refresh(&self.gfx, &self.cfg, &extra, self.mon, true);
                    let dir = crate::config::dir().join("shots");
                    let _ = std::fs::create_dir_all(&dir);
                    st.snapshot(&self.gfx, &self.pal, &dir.join("settings.png"));
                    st.close();
                }
            }
            return;
        }
        if shot {
            let sub = (lp > 0).then(|| (lp - 1) as usize);
            if let Some((items, anchor, up, center, _)) = self.menu_spec(wp) {
                let dir = crate::config::dir().join("shots");
                self.menu.snapshot(&self.gfx, &self.pal, items, anchor, up, center, self.mon, self.scale, sub, alt, &dir);
            }
            return;
        }
        self.menu.peek = peek;
        match self.cli_menu(wp) {
            // The extras and the tray menu only as shots.
            Some(CliMenu::Bar(s)) if !(8..=10).contains(&wp) => self.open_bar_menu(s),
            Some(CliMenu::Dock(x, y)) => self.dock_menu(x, y),
            _ => self.close_menu(true),
        }
        if lp > 0 && self.menu.is_open() {
            self.menu.open_sub_at(&self.gfx, &self.pal, (lp - 1) as usize);
        }
        self.menu.peek = false;
        if peek {
            self.one_shot(TIMER_MENU_PEEK, 2000);
        }
    }
}
