//! Off-screen renders of the switcher (`--switcher-render <dir>`): no window is shown, no
//! hotkey registered, no app touched.

use std::collections::HashMap;

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{draw, model};
use crate::ui::gfx::*;
use crate::ui::icons;

/// Sample apps (real icons where the program exists on this PC).
const SAMPLES: [(&str, &str); 14] = [
    ("Microsoft Edge", "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"),
    ("File Explorer", "C:\\Windows\\explorer.exe"),
    ("Terminal", "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App"),
    ("Notepad", "C:\\Windows\\System32\\notepad.exe"),
    ("Calculator", "shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
    ("Settings", "shell:AppsFolder\\windows.immersivecontrolpanel_cw5n1h2txyewy!microsoft.windows.immersivecontrolpanel"),
    ("Paint", "shell:AppsFolder\\Microsoft.Paint_8wekyb3d8bbwe!App"),
    ("Task Manager", "C:\\Windows\\System32\\Taskmgr.exe"),
    ("Registry Editor", "C:\\Windows\\regedit.exe"),
    ("Command Prompt", "C:\\Windows\\System32\\cmd.exe"),
    ("Snipping Tool", "shell:AppsFolder\\Microsoft.ScreenSketch_8wekyb3d8bbwe!App"),
    ("Control Panel", "C:\\Windows\\System32\\control.exe"),
    ("Character Map", "C:\\Windows\\System32\\charmap.exe"),
    ("An Application With A Very Long Name That Does Not Fit", ""),
];

/// `aroot --switcher-render <dir>`: the panel at scale 1.5 on a 1920 px wide display (6 apps at
/// full size; 14 apps shrunk to fit), light and dark, the selection on the first, middle and
/// last app, plus the picked-window label and a hidden app. Writes switcher-render.txt.
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let mut report = Vec::new();
    let g = match crate::ui::dialog::shared_gfx() {
        Ok(g) => g,
        Err(e) => {
            let _ = std::fs::write(dir.join("switcher-render.txt"), format!("no Direct2D: {e}"));
            return;
        }
    };
    let cfg = crate::config::Config::default();
    let s = 1.5;
    let mon_w = 1920.0;
    let avail = mon_w - 2.0 * model::EDGE * s;
    let Ok(fonts) = draw::Fonts::new(&g, s) else { return };
    for dark in [false, true] {
        let theme = if dark { "dark" } else { "light" };
        let pal = Palette::new(dark, cfg.glass_tint, cfg.accent);
        for n in [6usize, 14] {
            let geo = model::fit(n, avail, s);
            report.push(format!("{n} apps on {mon_w} px at {s}: {} shown, icon {} px, cell {} px, panel {}x{} px", geo.n, geo.icon, geo.cell, geo.w, geo.h));
            let apps = &SAMPLES[..geo.n];
            // Every shot of this size shares one surface (bitmaps belong to its render target).
            let pad = (60.0 * s).round();
            let (w, h) = ((geo.w + 2.0 * pad) as i32, (geo.h + 2.0 * pad) as i32);
            let Ok(surf) = Surface::new(&g, w, h) else { continue };
            let rt: ID2D1RenderTarget = (*surf.rt).clone();
            let px = geo.icon as i32;
            let mut bitmaps: HashMap<(String, i32), Option<draw::Icon>> = HashMap::new();
            for (_, src) in apps {
                let b = icons::load_fit(src, px, draw::Icon::fit(cfg.squircle_icons)).and_then(|p| draw::Icon::new(&g, &rt, &pal, &p, px as f32, cfg.squircle_icons));
                bitmaps.insert((src.to_string(), px), b);
            }
            let wall: Vec<u32> = crate::system::look::wallpaper::render(w as usize, h as usize, dark).into_iter().map(|p| p | 0xFF00_0000).collect();
            let mid = wall[(h as usize / 2) * w as usize + w as usize / 2];
            let mid_c = col((mid >> 16 & 0xFF) as f32 / 255.0, (mid >> 8 & 0xFF) as f32 / 255.0, (mid & 0xFF) as f32 / 255.0, 1.0);
            let icons_src: Vec<String> = apps.iter().map(|a| a.1.to_string()).collect();
            let last = geo.n - 1;
            let mut shots: Vec<(String, usize, String, Vec<bool>)> = vec![
                ("first".into(), 0, apps[0].0.into(), vec![]),
                ("middle".into(), geo.n / 2, apps[geo.n / 2].0.into(), vec![]),
                ("last".into(), last, apps[last].0.into(), vec![]),
            ];
            if n == 6 {
                // The key above Tab picked Terminal's second window; Notepad hidden.
                let mut hidden = vec![false; geo.n];
                hidden[3] = true;
                shots.push(("window".into(), 2, "Windows PowerShell — C:\\Business\\Github_Projects".into(), hidden));
            }
            for (name, sel, label, hidden) in shots {
                unsafe {
                    rt.BeginDraw();
                    rt.Clear(Some(&col(0.0, 0.0, 0.0, 1.0)));
                    let props = D2D1_BITMAP_PROPERTIES { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0 };
                    if let Ok(bmp) = rt.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(wall.as_ptr() as *const _), (w * 4) as u32, &props) {
                        rt.DrawBitmap(&bmp, Some(&rf(0.0, 0.0, w as f32, h as f32)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
                    }
                    // The DWM face is simulated over the wallpaper's middle colour.
                    set_sim_backdrop(Some(mid_c));
                    let sc = draw::Scene { geo, s, margin: pad, sel, icons: &icons_src, label: &label, hidden: &hidden };
                    draw::panel(&g, &rt, &fonts, &pal, &sc, &bitmaps);
                    set_sim_backdrop(None);
                    let _ = rt.EndDraw(None, None);
                }
                let path = dir.join(format!("switcher-{n}-{name}-{theme}.png"));
                match surf.save_png(&path) {
                    Ok(()) => report.push(format!("wrote {}", path.display())),
                    Err(e) => report.push(format!("failed {}: {e}", path.display())),
                }
            }
        }
    }
    let missing: Vec<&str> = SAMPLES.iter().filter(|(_, src)| !src.is_empty() && icons::load(src, 32).is_none()).map(|(n, _)| *n).collect();
    report.push(format!("sample icons not found on this PC: {}", if missing.is_empty() { "none".into() } else { missing.join(", ") }));
    let _ = std::fs::write(dir.join("switcher-render.txt"), report.join("\r\n"));
}
