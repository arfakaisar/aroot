//! Off-screen renders of the desktop (`--desktop-render <dir>`): no window is shown, nothing of
//! the running instance is touched. This PC's real Desktop items and its current wallpaper (the
//! wave wallpaper when there is none), at 2560 x 1600 @ 150 % and 1920 x 1080 @ 100 %, light and
//! dark: a selection, a rubber band, the right-click menus, the menu bar over it. Companion mode
//! (One Aroot): the see-through layer alone, and over Explorer's wallpaper with the default
//! widgets (Clock, Calendar, Batteries medium, `widgets_display=main`) where the live ones go.

use super::*;
use crate::ui::backdrop::GlassHost;
use crate::ui::bar::Bar;
use crate::ui::menu::{Menu, MenuItem, Popup};

/// The Dock's room at the bottom of the icon area (DIP): the icons stay above it.
const DOCK_ROOM: f32 = 84.0;
const BAR_H: f32 = 24.0;

/// What one picture shows.
#[derive(Clone, Copy, PartialEq)]
enum Shot {
    /// Two items selected, the desktop in front, a rubber band being drawn.
    Band,
    /// The same selection with an app in front (the grey label plate).
    Inactive,
    /// The right-click menu of an item.
    ItemMenu,
    /// The right-click menu of the empty desktop.
    DesktopMenu,
    /// Two items being dragged.
    Drag,
    /// Companion mode: the see-through windows over Explorer's wallpaper, with the widgets.
    Companion,
}

pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let Ok(g) = Gfx::new() else { return };
    let mut report = String::new();
    let list = items::scan(&items::desktop_dirs());
    report.push_str(&format!("desktop items: {}\r\n", list.len()));
    for (w, h, s) in [(2560, 1600, 1.5f32), (1920, 1080, 1.0)] {
        let mon = RECT { left: 0, top: 0, right: w, bottom: h };
        for dark in [false, true] {
            let tone = if dark { "dark" } else { "light" };
            let pal = Palette::new(dark, 0.25, crate::config::Accent::Auto);
            let (pic, info) = wallpaper(mon, dark);
            report.push_str(&format!("{w}x{h} {tone}: {info}\r\n"));
            for shot in [Shot::Band, Shot::Inactive, Shot::ItemMenu, Shot::DesktopMenu, Shot::Drag, Shot::Companion] {
                let name = match shot {
                    Shot::Band => "band",
                    Shot::Inactive => "inactive",
                    Shot::ItemMenu => "item-menu",
                    Shot::DesktopMenu => "desktop-menu",
                    Shot::Drag => "drag",
                    Shot::Companion => "companion",
                };
                let path = dir.join(format!("desktop-{w}x{h}-{tone}-{name}.png"));
                match render(&g, &pal, mon, s, &pic, &list, shot, dir, &path) {
                    Ok(()) => report.push_str(&format!("  {}\r\n", path.display())),
                    Err(e) => report.push_str(&format!("  {name}: {e}\r\n")),
                }
            }
        }
    }
    let _ = std::fs::write(dir.join("desktop-render.txt"), report);
}

/// The current wallpaper laid out on `mon` (this PC's primary monitor's picture and fit), or
/// the wave wallpaper when there is none.
fn wallpaper(mon: RECT, dark: bool) -> (wall::Picture, String) {
    let real = unsafe {
        let hm = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(hm, &mut mi);
        mi.rcMonitor
    };
    let mut srcs = wall::resolve(&[real]);
    if let Some(mut src) = srcs.pop() {
        src.mon = mon;
        src.area = mon;
        let pic = wall::compose(&src);
        if pic.file {
            return (pic, format!("wallpaper {:?} {}", src.fit, src.paths.first().cloned().unwrap_or_default()));
        }
    }
    let (w, h) = (mon.right - mon.left, mon.bottom - mon.top);
    let px = crate::system::look::wallpaper::render(w as usize, h as usize, dark);
    (wall::Picture { w, h, px, file: false }, "no wallpaper file: the wave wallpaper".into())
}

/// The average colour of the wallpaper's top rows (the menu bar's glass is simulated over it).
fn top_colour(pic: &wall::Picture, rows: i32) -> D2D1_COLOR_F {
    let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
    for y in (0..rows.min(pic.h)).step_by(2) {
        for x in (0..pic.w).step_by(8) {
            let p = pic.px[(y * pic.w + x) as usize];
            r += (p >> 16 & 0xFF) as u64;
            g += (p >> 8 & 0xFF) as u64;
            b += (p & 0xFF) as u64;
            n += 1;
        }
    }
    let n = n.max(1) as f32 * 255.0;
    col(r as f32 / n, g as f32 / n, b as f32 / n, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn render(g: &Gfx, pal: &Palette, mon: RECT, s: f32, pic: &wall::Picture, list: &[Item], shot: Shot, dir: &std::path::Path, path: &std::path::Path) -> Result<()> {
    let (w, h) = (mon.right - mon.left, mon.bottom - mon.top);
    let surf = Surface::new(g, w, h)?;
    let rt: &ID2D1RenderTarget = &surf.rt;
    let wall_bmp = picture_bitmap(&surf.rt, pic);
    // The icon area: under the menu bar, above the Dock.
    let area = RECT { left: 0, top: (BAR_H * s).round() as i32, right: w, bottom: h - (DOCK_ROOM * s).round() as i32 };
    let grid = Grid { area, s };
    let keys: Vec<String> = list.iter().map(|i| i.key.clone()).collect();
    let mut saved = HashMap::new();
    // Companion: the widgets where the live ones go (the icons keep out of them).
    let companion = shot == Shot::Companion;
    let widgets: Vec<crate::config::DeskItem> = if companion {
        // Clock and Calendar side by side, Batteries (medium) under them.
        let mut v = crate::config::default_widgets();
        v.truncate(2);
        v.push(crate::config::DeskItem { kind: crate::config::DeskKind::Batteries, mon: 0, col: 0, row: 1, size: crate::config::DeskSize::Medium });
        v[1].col = 1;
        v[1].row = 0;
        v
    } else {
        Vec::new()
    };
    let mons = [crate::ui::desk::Mon { area, s }];
    let rects: Vec<RECT> = crate::ui::desk::layout(&widgets, &mons).into_iter().map(|(_, r)| r).collect();
    let (mut cells, _) = grid::place(&keys, &mut saved, grid.dims(), &grid.blocked(&rects));
    let (fmt, _sign) = draw::label_format(g, s)?;
    let labels: Vec<Option<draw::Label>> = list.iter().map(|i| draw::label(g, &fmt, &i.name, s)).collect();
    let px = (grid::ICON * s).round() as i32;
    let mut bitmaps = HashMap::new();
    for it in list {
        if let Some(p) = crate::ui::icons::load(&it.path, px) {
            if let Some(b) = crate::ui::icons::to_bitmap(rt, &p) {
                bitmaps.insert(it.key.clone(), b);
            }
        }
    }
    let n = list.len();
    let mut sel = vec![false; n];
    let mut band = None;
    let mut drag = None;
    match shot {
        Shot::Band | Shot::Inactive => {
            // The second and third item selected; a band started below them.
            for k in [1, 2] {
                if k < n {
                    sel[k] = true;
                }
            }
            if shot == Shot::Band && n > 4 {
                let a = grid.rect(cells[3]);
                let b = grid.rect(cells[4.min(n - 1)]);
                band = Some(RECT { left: b.left - (40.0 * s) as i32, top: a.top + (20.0 * s) as i32, right: a.right - (10.0 * s) as i32, bottom: b.bottom - (30.0 * s) as i32 });
                for x in sel.iter_mut().take(5).skip(3) {
                    *x = true;
                }
            }
        }
        Shot::ItemMenu | Shot::Companion => {
            if n > 0 {
                sel[0] = true;
            }
        }
        Shot::Drag => {
            for k in [0, 1] {
                if k < n {
                    sel[k] = true;
                }
            }
            drag = Some(((-260.0 * s) as i32, (140.0 * s) as i32));
        }
        Shot::DesktopMenu => {}
    }
    if shot == Shot::Drag && n > 2 {
        // Someone dropped one far to the left earlier: it stays there.
        cells[2] = (grid.dims().0 - 1, 0);
    }
    let icons = draw::Icons {
        grid,
        items: list,
        cells: &cells,
        sel: &sel,
        labels: &labels,
        bitmaps: &bitmaps,
        band,
        drag,
        front: shot != Shot::Inactive,
        editing: None,
        pal,
    };
    if companion {
        // The layer the see-through window shows, alone (its alpha is what the PNG keeps)...
        let layer = Surface::new(g, w, h)?;
        let lrt: &ID2D1RenderTarget = &layer.rt;
        let mut lbitmaps = HashMap::new();
        for it in list {
            if let Some(p) = crate::ui::icons::load(&it.path, px) {
                if let Some(b) = crate::ui::icons::to_bitmap(lrt, &p) {
                    lbitmaps.insert(it.key.clone(), b);
                }
            }
        }
        let licons = draw::Icons { bitmaps: &lbitmaps, ..icons };
        let scene = draw::Scene { origin: (0, 0), wall: None, bg: SEE_THROUGH, icons: Some(licons), clip: None };
        unsafe {
            lrt.BeginDraw();
            draw::scene(lrt, &scene);
            lrt.EndDraw(None, None)?;
        }
        let lp = path.with_file_name(format!("{}-layer.png", path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()));
        layer.save_png(&lp)?;
        // ...then over Explorer's wallpaper, the widgets above it.
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&NO_WALL));
            if let Some(b) = &wall_bmp {
                let sz = b.GetSize();
                rt.DrawBitmap(b, Some(&rf(0.0, 0.0, sz.width, sz.height)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
            rt.EndDraw(None, None)?;
        }
        overlay(rt, &lp, w, h, 0, 0);
        unsafe {
            rt.BeginDraw();
            crate::ui::desk::draw_layout(g, rt, pal, &widgets, &mons, (0, 0), top_colour(pic, h / 3));
            rt.EndDraw(None, None)?;
        }
    } else {
        let scene = draw::Scene { origin: (0, 0), wall: wall_bmp.as_ref(), bg: NO_WALL, icons: Some(icons), clip: None };
        unsafe {
            rt.BeginDraw();
            draw::scene(rt, &scene);
            rt.EndDraw(None, None)?;
        }
    }
    // The menu bar over it (glass simulated over the wallpaper's top colour), as the app draws it.
    set_sim_backdrop(Some(top_colour(pic, (BAR_H * s) as i32)));
    let dark = pal.dark;
    // Parts of this picture only (a part of another picture is never read by mistake).
    let tmp = dir.join("desktop-parts").join(path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let _ = std::fs::create_dir_all(&tmp);
    if let Ok(mut bar) = Bar::new(g, GlassHost::new(None, HWND::default(), dark), HWND::default()) {
        bar.configure(g, mon, s, BAR_H, "");
        let ctx = crate::ui::appmenus::Ctx { keys: false, desktop: true };
        bar.app_name = if shot == Shot::Inactive { "Notepad".into() } else { "File Explorer".into() };
        bar.titles = crate::ui::appmenus::profile_set(crate::ui::appmenus::Profile::Finder, &ctx).titles();
        bar.glass = true;
        bar.light_text = dark;
        bar.battery = Some((76, crate::ui::bar::Power::Battery));
        let bp = tmp.join("bar.png");
        if bar.snapshot(g, pal, &bp).is_ok() {
            overlay(rt, &bp, w, h, bar.x - mon.left, bar.y - mon.top);
        }
    }
    // The right-click menu.
    if matches!(shot, Shot::ItemMenu | Shot::DesktopMenu) {
        let items = if shot == Shot::ItemMenu {
            vec![
                MenuItem::new("Open", 1),
                MenuItem::sep(),
                MenuItem::new("Move to Trash", 1),
                MenuItem::sep(),
                MenuItem::new("Get Info", 1),
                MenuItem::new("Rename", 1),
                MenuItem::sep(),
                MenuItem::new("Show in File Explorer", 1),
            ]
        } else {
            vec![
                MenuItem::new("New Folder", 1),
                MenuItem::sep(),
                MenuItem::new("Get Info", 1),
                MenuItem::sep(),
                MenuItem::new("Change Wallpaper…", 1),
                MenuItem::new("Edit Widgets…", 1),
                MenuItem::sep(),
                MenuItem::new("Clean Up", 1),
            ]
        };
        let anchor = if shot == Shot::ItemMenu && n > 0 {
            let r = grid.rect(cells[0]);
            ((r.left + r.right) / 2, r.top + (40.0 * s) as i32)
        } else {
            ((w as f32 * 0.42) as i32, (h as f32 * 0.38) as i32)
        };
        let host = || GlassHost::new(None, HWND::default(), dark);
        set_sim_backdrop(Some(col(0.5, 0.5, 0.55, 1.0)));
        if let (Ok(root), Ok(sub)) = (Popup::new(g, host(), HWND::default()), Popup::new(g, host(), HWND::default())) {
            let mut menu = Menu::new(root, sub);
            let md = tmp.join("menu");
            menu.snapshot(g, pal, items, anchor, false, false, mon, s, None, false, &md);
            let at = std::fs::read_to_string(md.join("layout.txt")).ok().and_then(|t| {
                let mut p = t.lines().next()?.split_whitespace().skip(1);
                Some((p.next()?.parse::<i32>().ok()?, p.next()?.parse::<i32>().ok()?))
            });
            if let Some((x, y)) = at {
                overlay(rt, &md.join("root.png"), w, h, x, y);
            }
        }
    }
    set_sim_backdrop(None);
    surf.save_png(path)
}

/// Draw a PNG (premultiplied) over the surface at (x, y).
fn overlay(rt: &ID2D1RenderTarget, png: &std::path::Path, w: i32, h: i32, x: i32, y: i32) {
    let Some(px) = crate::ui::icons::load_image(&png.to_string_lossy(), w as u32, h as u32) else { return };
    let Some(b) = crate::ui::icons::to_bitmap(rt, &px) else { return };
    unsafe {
        rt.BeginDraw();
        rt.DrawBitmap(&b, Some(&rf(x as f32, y as f32, x as f32 + px.w as f32, y as f32 + px.h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        let _ = rt.EndDraw(None, None);
    }
}
