//! Off-screen renders of the welcome window (`--welcome-render`): no window is shown.

use super::*;

/// `aroot --welcome-render [--dark] [--out <dir>]`: every step as PNGs at scale 2 over a stand-in
/// wallpaper, with sample choices; also what some options do to the small desktop, a frame in
/// the middle of a step, and one step on a PC with a single display and the keyboard focus.
pub fn render_png(dark: bool, dir: &std::path::Path) -> Vec<String> {
    let _ = std::fs::create_dir_all(dir);
    let theme = if dark { "dark" } else { "light" };
    let base = Choices { theme: dark as u8, ..sample() };
    let accent = crate::config::Accent::SWATCHES;
    let pal = |c: &Choices| Palette::new(dark, c.glass, accent[(c.accent as usize).min(accent.len() - 1)]);
    // (name, step, choices, the seconds into the step or None = at rest, the focus)
    #[allow(clippy::type_complexity)]
    let shots: Vec<(&str, usize, Choices, Option<f32>, Option<Hit>)> = vec![
        ("1-look", 0, base.clone(), None, None),
        ("1-look-pink", 0, Choices { accent: 3, glass: 0.9, ..base.clone() }, None, None),
        ("2-dock", 1, base.clone(), None, None),
        ("2-dock-large", 1, Choices { icon_size: 88.0, mag: Some(2.0), ..base.clone() }, None, None),
        ("2-dock-one-display", 1, Choices { displays: 1, mag: None, ..base.clone() }, None, Some(Hit::Row(2))),
        ("3-menu-bar", 2, base.clone(), None, None),
        ("3-menu-bar-all", 2, Choices { all_bars: true, hide_taskbar: false, dock_display: 2, ..base.clone() }, None, None),
        ("4-permissions", 3, base.clone(), None, None),
        ("4-permissions-on", 3, Choices { autostart: true, notify_busy: true, ..base.clone() }, None, Some(Hit::Next)),
        ("4-permissions-failed", 3, Choices { notify_failed: true, takeover: true, ..base.clone() }, None, None),
        ("move-1-to-2", 0, base, Some(0.22), None),
    ];
    let mut report = Vec::new();
    for (name, step, c, at, focus) in shots {
        let path = dir.join(format!("welcome-{name}-{theme}.png"));
        match Win::new(pal(&c), 2.0, c, step) {
            Ok(mut w) => {
                if let Some(t) = at {
                    // On its way to the next step.
                    w.go(step + 1);
                    let mut left = t;
                    while left > 0.0 {
                        w.step_anim(0.01);
                        left -= 0.01;
                    }
                }
                w.focus = focus;
                w.paint(true);
                match w.surf.save_png(&path) {
                    Ok(()) => report.push(format!("wrote {}", path.display())),
                    Err(e) => report.push(format!("failed {}: {e}", path.display())),
                }
                // How long one frame takes (the animation's budget is about 16 ms).
                let t = Instant::now();
                for _ in 0..5 {
                    w.paint(false);
                }
                report.push(format!("{name}: {:.1} ms a frame", t.elapsed().as_secs_f32() * 200.0));
            }
            Err(e) => report.push(format!("failed {}: {e}", path.display())),
        }
    }
    take_asks();
    report
}
