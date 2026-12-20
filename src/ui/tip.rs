//! The tooltip of a menu bar item (HIG: a short description after a moment of rest): one small
//! click-through window drawn in software, solid, in the colours of the menus. It is made the
//! first time one shows. When it shows is decided in `app/bar_tips.rs`.

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::ui::gfx::*;

/// Text size, line height, padding, corner radius (concentric with small controls), the widest
/// text and the room around it for the shadow (DIP).
const TEXT: f32 = 12.0;
const LINE: f32 = 16.0;
const PAD: (f32, f32) = (9.0, 5.0);
const RADIUS: f32 = 7.0;
const MAX_W: f32 = 300.0;
const ROOM: f32 = 12.0;
/// Gap under the bar.
const GAP: f32 = 5.0;
/// An app's tip may have many lines (a meter): the first ones.
const MAX_LINES: usize = 4;

pub struct Tip {
    pub hwnd: HWND,
    surf: Surface,
    shown: bool,
}

/// Left edge of a tip `w` wide under the middle `cx` of an item, inside `l..r` with margin `m`.
fn place_x(cx: f32, w: f32, l: f32, r: f32, m: f32) -> f32 {
    (cx - w / 2.0).min(r - m - w).max(l + m)
}

/// The lines shown of a text: without empty ones, at most `MAX_LINES`.
fn lines(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty()).take(MAX_LINES).collect()
}

impl Tip {
    /// `hwnd`: a layered, click-through window that never takes the focus.
    pub fn new(g: &Gfx, hwnd: HWND) -> Result<Tip> {
        Ok(Tip { hwnd, surf: Surface::new(g, 1, 1)?, shown: false })
    }

    /// Show `text` under a bar item: `cx` its middle, `top` the bar's lower edge (screen px).
    pub fn show(&mut self, g: &Gfx, pal: &Palette, text: &str, (cx, top): (i32, i32), mon: &RECT, s: f32) {
        let Some((x, y)) = self.draw(g, pal, text, (cx as f32, top as f32), mon, s) else { return };
        self.surf.present(self.hwnd, x, y, 255);
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.shown = true;
    }

    pub fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    /// Draw it; its window's place on screen. None = nothing to say.
    fn draw(&mut self, g: &Gfx, pal: &Palette, text: &str, (cx, top): (f32, f32), mon: &RECT, s: f32) -> Option<(i32, i32)> {
        let wide = (mon.right - mon.left) as f32;
        // Windows' text size, as far as the display takes it.
        let z = s * crate::ui::textsize::zoom(s, (wide, (mon.bottom - mon.top) as f32), (MAX_W + 40.0, 200.0));
        let fmt = g.text_format_scaled(TEXT * z, z, DWRITE_FONT_WEIGHT_NORMAL).ok()?;
        let lines: Vec<String> = lines(text).into_iter().map(|l| fit_text(g, &fmt, l, MAX_W * z)).collect();
        let tw = lines.iter().map(|l| g.measure(&fmt, l)).fold(0.0, f32::max);
        if tw <= 0.0 {
            return None;
        }
        let room = (ROOM * z).ceil();
        let (bw, bh) = ((tw + PAD.0 * 2.0 * z).ceil(), (LINE * lines.len() as f32 * z + PAD.1 * 2.0 * z).ceil());
        self.surf.resize((bw + room * 2.0) as i32, (bh + room * 2.0) as i32).ok()?;
        let x = place_x(cx, bw, mon.left as f32, mon.right as f32, 6.0 * s).round() - room;
        let y = top + (GAP * s).round() - room;
        let rt: &ID2D1RenderTarget = &self.surf.rt;
        let face = pal.opaque.unwrap_or(D2D1_COLOR_F { a: 1.0, ..pal.menu_glass });
        let r = rf(room, room, room + bw, room + bh);
        let rad = (RADIUS * z).min(bh / 2.0);
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if let Ok(brush) = rt.CreateSolidColorBrush(&face, None) {
                // A soft shadow: rings that add up towards the edge (the face is solid above).
                if !pal.hc {
                    let n = 7;
                    for k in (1..=n).rev() {
                        let d = k as f32 * 1.3 * z;
                        brush.SetColor(&col(0.0, 0.0, 0.0, if pal.dark { 0.055 } else { 0.028 }));
                        rt.FillRoundedRectangle(&rr(r.left - d, r.top - d + 2.0 * z, r.right + d, r.bottom + d + 2.0 * z, rad + d), &brush);
                    }
                }
                brush.SetColor(&face);
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), &brush);
                let lw = s.round().max(1.0);
                brush.SetColor(&if pal.hc { pal.text } else { with_a(pal.text, 0.14) });
                rt.DrawRoundedRectangle(&rr(r.left + lw / 2.0, r.top + lw / 2.0, r.right - lw / 2.0, r.bottom - lw / 2.0, rad - lw / 2.0), &brush, lw, None);
                brush.SetColor(&pal.text);
                for (k, l) in lines.iter().enumerate() {
                    let v: Vec<u16> = l.encode_utf16().collect();
                    let t = r.top + PAD.1 * z + k as f32 * LINE * z;
                    rt.DrawText(&v, &fmt, &rf(r.left + PAD.0 * z, t, r.right + room, t + LINE * z), &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
            }
            let _ = rt.EndDraw(None, None);
        }
        Some((x as i32, y as i32))
    }
}

/// Part of `--bar-render`: tips in light, dark and a solid look, as `tip-*.png` (no window).
#[cfg(aroot_dev)]
pub fn render_png(g: &Gfx, dir: &std::path::Path) {
    let Ok(mut tip) = Tip::new(g, HWND::default()) else { return };
    let mon = RECT { left: 0, top: 0, right: 3840, bottom: 2160 };
    for dark in [false, true] {
        let mut pal = Palette::new(dark, 0.25, crate::config::Accent::Blue);
        let tag = if dark { "dark" } else { "light" };
        for (name, text) in [("battery", "Battery: 76%, battery saver is on"), ("tray", "Syncthing\nUp to date\n\nDown 1.2 MB/s, up 88 kB/s"), ("long", "A very long tip of some app that says everything about itself in one line without an end")] {
            if tip.draw(g, &pal, text, (600.0, 48.0), &mon, 2.0).is_some() {
                let _ = tip.surf.save_png(&dir.join(format!("tip-{name}-{tag}.png")));
            }
        }
        pal.opaque = Some(if dark { col(0.15, 0.15, 0.16, 1.0) } else { col(0.93, 0.93, 0.95, 1.0) });
        if tip.draw(g, &pal, "Control Center", (600.0, 48.0), &mon, 1.0).is_some() {
            let _ = tip.surf.save_png(&dir.join(format!("tip-solid-{tag}.png")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_stays_on_its_display() {
        assert_eq!(place_x(500.0, 100.0, 0.0, 1000.0, 6.0), 450.0);
        assert_eq!(place_x(990.0, 100.0, 0.0, 1000.0, 6.0), 894.0);
        assert_eq!(place_x(-1915.0, 100.0, -1920.0, 0.0, 6.0), -1914.0);
    }

    #[test]
    fn an_apps_tip_is_cut_to_a_few_lines() {
        assert_eq!(lines("Steam\r\n\r\n 2 friends \n"), vec!["Steam", "2 friends"]);
        assert_eq!(lines("1\n2\n3\n4\n5").len(), MAX_LINES);
        assert!(lines(" \n").is_empty());
    }
}
