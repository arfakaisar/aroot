//! Off-screen renders (`--capture-render`): no window, sample targets, nothing is written.

use super::*;
use std::time::Duration;

/// `aroot --capture-render <dir>`: Quick Capture's states as PNGs (light, dark, and colours as
/// a contrast theme has them), and the save at a few moments.
pub fn render_png(dir: &std::path::Path) {
    let _ = std::fs::create_dir_all(dir);
    let target = |p: &str, n: &str| CaptureTarget { prefix: p.into(), name: n.into(), file: format!("C:\\Notes\\Vault\\{n}.md") };
    let targets = [target("i", "Inbox"), target("w", "Work"), target("h", "Home"), target("r", "Reading List")];
    let long = "Trip in April\r\ncompare the night train with the early flight, and ask Ana which weekend suits her before booking anything\r\ntickets";
    let ago = |ms: u64| Instant::now().checked_sub(Duration::from_millis(ms));
    for theme in ["light", "dark", "contrast"] {
        let mut pal = Palette::new(theme != "light", 0.25, crate::config::Accent::Auto);
        if theme == "contrast" {
            contrast(&mut pal);
        }
        let shot = |name: &str, set: &dyn Fn(&mut View)| {
            let Ok(mut v) = View::new(pal, 1.5) else { return };
            v.targets = targets.to_vec();
            v.sync();
            set(&mut v);
            v.sync();
            let m = v.margin;
            if v.surf.resize((v.w + 2.0 * m) as i32, (v.tall() + 2.0 * m).ceil() as i32).is_err() {
                return;
            }
            v.render(1.0, true);
            let _ = v.surf.save_png(&dir.join(format!("capture-{name}-{theme}.png")));
        };
        let typed = |v: &mut View, t: &str| {
            v.text = t.into();
            v.caret = t.encode_utf16().count() as u32;
            v.sel = (v.caret, v.caret);
        };
        shot("empty", &|_| {});
        shot("typed", &|v| typed(v, "Call the framer about the poster"));
        shot("prefix", &|v| typed(v, "w Send the invoice"));
        shot("lines", &|v| typed(v, long));
        shot("selected", &|v| {
            typed(v, long);
            v.sel = (5, 60);
            v.caret = 60;
        });
        shot("scrolled", &|v| typed(v, &"One more line of a note that is far too long\r\n".repeat(14)));
        shot("targets", &|v| {
            typed(v, "Finish the third chapter");
            v.pick = Some(3);
            v.sync();
            v.set_panel(Panel::Targets);
        });
        shot("error", &|v| {
            typed(v, "Call the framer about the poster");
            v.set_panel(Panel::Message("The note is in use by another program.".into()));
        });
        shot("setup", &|v| {
            v.targets.clear();
            v.set_panel(Panel::Setup);
        });
        shot("writing", &|v| {
            typed(v, "Call the framer about the poster");
            v.sync();
            v.send();
            typed(v, "");
            v.writing = ago(700);
        });
        for ms in [60, 160, 240, 600] {
            shot(&format!("saved-{ms}"), &|v| {
                typed(v, "Send the invoice");
                v.pick = Some(1);
                v.sync();
                v.send();
                typed(v, "");
                v.done("Work");
                v.check = ago(ms);
                v.saved = ago(ms).map(|t| ("Work".into(), t));
                match &mut v.ghost {
                    Some(g) if ms < 180 => g.since = ago(ms),
                    g => *g = None,
                }
            });
        }
    }
}

/// The colours of Windows' "Aquatic" contrast theme, as `Palette::new` takes them from the system.
fn contrast(p: &mut Palette) {
    let (bg, fg) = (col(0.125, 0.125, 0.125, 1.0), col(1.0, 1.0, 1.0, 1.0));
    p.hc = true;
    p.opaque = Some(bg);
    (p.glass, p.menu_glass) = (bg, bg);
    (p.text, p.text2, p.separator, p.hairline) = (fg, fg, fg, fg);
    p.text3 = col(0.65, 0.65, 0.65, 1.0);
    p.accent = col(0.557, 0.89, 0.941, 1.0);
    p.on_accent = col(0.149, 0.212, 0.227, 1.0);
    p.hover = p.accent;
    p.control = bg;
    (p.rim_top, p.rim_bottom, p.rim, p.contour, p.glass_shadow, p.shadow) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
}
