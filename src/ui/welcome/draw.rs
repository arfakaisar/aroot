//! The welcome window as drawn: the stage, the step's title and options, the buttons. The
//! options are the ones of System Settings, with the same controls and actions.

use windows_numerics::Matrix3x2;

use super::*;
use crate::ui::settings::{self, model::Pics, pictures};
use crate::ui::widgets::{self as wg, segmented, slider, switch};

const ROW_H: f32 = 38.0;
const ROW_NOTE_H: f32 = 48.0;
const ROW_PICS_H: f32 = 78.0;
const SLIDER_W: f32 = 190.0;
/// Room for the word at a slider's end.
const END_W: f32 = 52.0;
/// The Magnification slider's left end switches it off.
const MAG_OFF: f32 = 0.05;

/// An option's control and what it shows.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    Pics(usize),
    Swatches(usize),
    /// Value 0..1, the words at its ends.
    Slider(f32, &'static str, &'static str),
    Seg(Vec<&'static str>, usize),
    Switch(bool),
    /// Windows asks the user meanwhile.
    Busy,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    label: &'static str,
    note: &'static str,
    pub(super) kind: Kind,
    /// With the value put in by `act_at`.
    act: Act,
}

fn row(label: &'static str, kind: Kind, act: Act) -> Row {
    Row { label, note: "", kind, act }
}

fn title(step: usize) -> (&'static str, &'static str) {
    match step {
        0 => ("Welcome to Aroot", "A menu bar and a Dock for Windows. Choose a look to start with.\nEverything here can be changed later in System Settings."),
        1 => ("Your Dock", "The apps you keep and the ones that are open.\nDrag icons to arrange them, or drag one out of the Dock to remove it."),
        2 => ("Menu Bar and Taskbar", "Menus on the left, status on the right.\nThe Windows taskbar can step aside; it comes back when Aroot quits."),
        _ => ("Permissions", "Aroot works without any of these. While a game is in front,\nit hides, stops drawing and never touches the game."),
    }
}

impl Win {
    /// The step's options.
    pub(super) fn rows(&self) -> Vec<Row> {
        let c = &self.c;
        let two = c.displays > 1;
        match self.step {
            0 => vec![
                row("Appearance", Kind::Pics(c.theme as usize), Act::Theme(0)),
                row("Accent colour", Kind::Swatches(c.accent as usize), Act::Accent(0)),
                row("Liquid Glass", Kind::Slider(c.glass, "Clear", "Tinted"), Act::Glass(0.0)),
            ],
            1 => {
                let mag = c.mag.map_or(0.0, |m| MAG_OFF + ((m - 1.2) / 1.3).clamp(0.0, 1.0) * (1.0 - MAG_OFF));
                let mut v = vec![
                    row("Size", Kind::Slider(((c.icon_size - 32.0) / 64.0).clamp(0.0, 1.0), "Small", "Large"), Act::IconSize(0.0)),
                    row("Magnification", Kind::Slider(mag, "Off", "Large"), Act::Mag(0.0)),
                    row("Hide the Dock", Kind::Seg(vec!["When Covered", "Never", "Always"], c.dock_mode as usize), Act::DockMode(0)),
                ];
                if two {
                    let mut l = vec!["Display in Use", "Main", "Second", "Third"];
                    l.truncate((c.displays + 1).clamp(2, 4));
                    let sel = (c.dock_display as usize).min(l.len() - 1);
                    v.push(row("Show the Dock on", Kind::Seg(l, sel), Act::DockDisplay(0)));
                }
                v
            }
            2 => {
                let mut v = vec![row("Menu bar size", Kind::Seg(vec!["Small", "Medium", "Large"], c.bar_size as usize), Act::BarSize(0))];
                if two {
                    v.push(row("Show the menu bar on", Kind::Seg(vec!["Main Display", "All Displays"], c.all_bars as usize), Act::BarDisplays(0)));
                }
                v.push(row("Hide the Windows taskbar", Kind::Switch(c.hide_taskbar), Act::HideTaskbar));
                if c.battery {
                    v.push(row("Show the battery percentage", Kind::Switch(c.battery_pct), Act::BatteryPct));
                }
                v
            }
            _ => {
                let note = if c.notify_busy {
                    "Answer Windows’ prompts to finish"
                } else if c.notify_failed {
                    "Couldn’t turn it on. System Settings › General says why"
                } else {
                    "Windows asks once for permission; nothing is read before that"
                };
                vec![
                    Row { note: "Starts with Windows, for your account only", ..row("Open Aroot at login", Kind::Switch(c.autostart), Act::Autostart) },
                    Row { note: "Win+S, Win+D, Win+A and Win+N, after you sign out once", ..row("Use Windows shortcuts for Aroot", Kind::Switch(c.takeover), Act::Integration(0)) },
                    Row { note, ..row("Show all notifications in Aroot", if c.notify_busy { Kind::Busy } else { Kind::Switch(c.notify) }, Act::Integration(1)) },
                ]
            }
        }
    }

    /// Each option's rect and its control's (body px).
    pub(super) fn places(&self, rows: &[Row]) -> Vec<(D2D_RECT_F, D2D_RECT_F)> {
        let s = self.s;
        let (l, r) = (CARD_X * s, (W - CARD_X) * s);
        let mut y = CARD_Y * s;
        rows.iter()
            .map(|row| {
                let h = match &row.kind {
                    Kind::Pics(_) => ROW_PICS_H,
                    _ if !row.note.is_empty() => ROW_NOTE_H,
                    _ => ROW_H,
                } * s;
                let whole = rf(l, y, r, y + h);
                let (cy, cr) = (y + h / 2.0, r - 14.0 * s);
                let ctl = |w: f32, h: f32| rf(cr - w * s, (cy - h * s / 2.0).round(), cr, (cy + h * s / 2.0).round());
                let c = match &row.kind {
                    Kind::Pics(_) => {
                        let w = settings::pics_width(Pics::Appearance.labels().len()) * s;
                        rf(cr - w, y + 9.0 * s, cr, y + h - 9.0 * s)
                    }
                    Kind::Swatches(_) => ctl(settings::SWATCHES_W, settings::SWATCH_D),
                    Kind::Slider(..) => {
                        let c = ctl(SLIDER_W, 16.0);
                        rf(c.left - END_W * s, c.top, c.right - END_W * s, c.bottom)
                    }
                    Kind::Seg(l, _) => ctl(l.len() as f32 * 98.0, 24.0),
                    Kind::Switch(_) => ctl(settings::SWITCH_W, settings::SWITCH_H),
                    Kind::Busy => ctl(18.0, 18.0),
                };
                y += h;
                (whole, c)
            })
            .collect()
    }

    /// What option `row` becomes with a click, drag or step at `x`. None = nothing.
    pub(super) fn act_at(&self, row: &Row, c: &D2D_RECT_F, x: f32) -> Option<Act> {
        Some(match &row.kind {
            Kind::Pics(_) => row.act.with_index(settings::pic_at(c, Pics::Appearance.labels().len(), x, self.s) as u8),
            Kind::Swatches(_) => row.act.with_index(settings::swatch_at(c, x, self.s) as u8),
            Kind::Slider(..) => return self.act_for(row, slider::value_at(c, 0.0, x)),
            Kind::Seg(l, _) => row.act.with_index(segmented::segment_at(c, l.len(), x) as u8),
            Kind::Switch(_) => row.act,
            Kind::Busy => return None,
        })
    }

    /// A slider option at value `v` (0..1).
    pub(super) fn act_for(&self, row: &Row, v: f32) -> Option<Act> {
        match row.act {
            Act::Mag(_) if v < MAG_OFF => self.c.mag.is_some().then_some(Act::MagOn),
            Act::Mag(_) => Some(row.act.with_value((v - MAG_OFF) / (1.0 - MAG_OFF))),
            a => Some(a.with_value(v)),
        }
    }

    /// Option `i` at the next value in direction `d` (← / →). None = at its end.
    pub(super) fn stepped(&self, row: &Row, d: i32) -> Option<Act> {
        let next = |sel: usize, n: usize| segmented::step(sel, n, d).map(|k| row.act.with_index(k as u8));
        match &row.kind {
            Kind::Pics(sel) => next(*sel, Pics::Appearance.labels().len()),
            Kind::Swatches(sel) => next(*sel, crate::config::Accent::SWATCHES.len()),
            Kind::Seg(l, sel) => next(*sel, l.len()),
            Kind::Slider(v, ..) => slider::stepped(*v, d as f32).and_then(|v| self.act_for(row, v)),
            _ => None,
        }
    }

    #[cfg(test)]
    /// Option `i` set to something else than now.
    pub(super) fn other_value(&self, i: usize) -> Act {
        let row = &self.rows()[i];
        self.stepped(row, 1).or_else(|| self.stepped(row, -1)).unwrap_or(row.act)
    }

    /// The buttons at the bottom: what they do, their rects and names.
    pub(super) fn buttons(&self) -> Vec<(Hit, D2D_RECT_F, &'static str)> {
        let s = self.s;
        let y = (H - 18.0 - BTN_H) * s;
        let b = |x: f32, w: f32| rf((x * s).round(), y.round(), ((x + w) * s).round(), (y + BTN_H * s).round());
        let mut v = Vec::new();
        if self.step > 0 {
            v.push((Hit::Back, b(20.0, 88.0), "Back"));
        }
        v.push((Hit::Skip, b(W - 20.0 - 112.0 - 8.0 - 88.0, 88.0), "Skip"));
        v.push((Hit::Next, b(W - 20.0 - 112.0, 112.0), if self.step + 1 < STEPS { "Continue" } else { "Get Started" }));
        v
    }

    /// Lay out and draw everything; `backdrop` = over a stand-in wallpaper (PNG checks).
    pub(super) fn paint(&mut self, backdrop: bool) {
        let (w, h) = self.size();
        let m = self.margin();
        let s = self.s;
        let _ = self.surf.resize((w + 2.0 * m) as i32, (h + 2.0 * m) as i32);
        let rows = self.rows();
        let places = self.places(&rows);
        let mut hits: Vec<(Hit, D2D_RECT_F)> = places.iter().enumerate().map(|(k, (_, c))| (Hit::Row(k), inflate(c, 4.0 * s))).collect();
        hits.extend(self.buttons().iter().map(|(h, r, _)| (*h, *r)));
        hits.push((Hit::Close, rf(10.0 * s, 8.0 * s, 32.0 * s, 30.0 * s)));
        self.hits = hits;
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        self.make_under(&rt);
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if self.pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                let all = rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32);
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(all.right, all.bottom), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&all, &br);
                }
            }
            if let Some((_, b)) = &self.under {
                rt.DrawBitmap(b, None, 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
            rt.SetTransform(&Matrix3x2::translation(m, m));
            if let Ok(brush) = rt.CreateSolidColorBrush(&self.pal.text, None) {
                self.paint_body(&rt, &brush, &rows, &places);
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
    }

    /// The body with its shadow is the same in every frame: a picture of it, made once per look.
    fn make_under(&mut self, rt: &ID2D1RenderTarget) {
        let key = self.pal.look_key() ^ ((self.s * 1000.0) as u64).rotate_left(40);
        if self.under.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let (w, h) = self.size();
        let (m, s) = (self.margin(), self.s);
        let size = D2D_SIZE_F { width: w + 2.0 * m, height: h + 2.0 * m };
        let made = unsafe {
            (|| -> Result<ID2D1Bitmap> {
                let t = rt.CreateCompatibleRenderTarget(Some(&size), None, None, D2D1_COMPATIBLE_RENDER_TARGET_OPTIONS_NONE)?;
                let b = t.CreateSolidColorBrush(&self.pal.text, None)?;
                let r = rf(m, m, m + w, m + h);
                let rad = RADIUS * s;
                t.BeginDraw();
                t.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
                if !self.pal.hc {
                    glass_shadow(&t, &b, r, rad, if self.pal.dark { 0.55 } else { 0.34 }, 13.0 * s, 9.0 * s, m);
                }
                b.SetColor(&settings::colors(&self.pal).bg);
                t.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), &b);
                t.EndDraw(None, None)?;
                t.GetBitmap()
            })()
        };
        self.under = made.ok().map(|b| (key, b));
    }

    unsafe fn paint_body(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, rows: &[Row], places: &[(D2D_RECT_F, D2D_RECT_F)]) {
        let (w, h) = self.size();
        let s = self.s;
        let pal = &self.pal;
        let line = settings::colors(pal).line;
        let all = rf(0.0, 0.0, w, h);
        // The stage fills the window's top, its corners the window's.
        let stage = rf(0.0, 0.0, w, (STAGE_H * s).round());
        if let Some(shape) = self.g.rounded(all, RADIUS * s) {
            rt.PushAxisAlignedClip(&stage, D2D1_ANTIALIAS_MODE_ALIASED);
            with_clip(rt, &shape, || self.draw_stage(rt, b, &stage));
            rt.PopAxisAlignedClip();
        }
        b.SetColor(&line);
        rt.FillRectangle(&rf(0.0, stage.bottom - s.round().max(1.0), w, stage.bottom), b);
        // The window's edge over both.
        b.SetColor(&if pal.hc {
            pal.text
        } else if pal.dark {
            col(1.0, 1.0, 1.0, 0.14)
        } else {
            col(0.0, 0.0, 0.0, 0.12)
        });
        rt.DrawRoundedRectangle(&rr(0.5, 0.5, w - 0.5, h - 0.5, RADIUS * s - 0.5), b, 1.0, None);
        self.paint_close(rt, b);
        // The step's text and options come in together.
        let p = self.a.page.x.clamp(0.0, 1.0);
        if p > 0.999 {
            self.paint_page(rt, b, rows, places);
        } else if p > 0.004 {
            let mut at = Matrix3x2::identity();
            rt.GetTransform(&mut at);
            let params = D2D1_LAYER_PARAMETERS {
                contentBounds: rf(0.0, stage.bottom, w, (H - 18.0 - BTN_H - 4.0) * s),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: p,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            rt.PushLayer(&params, None);
            let dx = if crate::ui::appearance::reduce_motion() { 0.0 } else { (1.0 - p) * 22.0 * s };
            rt.SetTransform(&(Matrix3x2::translation(dx, 0.0) * at));
            self.paint_page(rt, b, rows, places);
            rt.SetTransform(&at);
            rt.PopLayer();
        }
        self.paint_footer(rt, b);
        self.paint_focus(rt, b, places);
    }

    /// The red light (the only one of the three that does something here).
    unsafe fn paint_close(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush) {
        let s = self.s;
        let hot = self.hover == Some(Hit::Close);
        let c = pt(21.0 * s, 19.0 * s);
        let e = |r: f32| D2D1_ELLIPSE { point: c, radiusX: r * s, radiusY: r * s };
        b.SetColor(&if self.active || hot { col(1.0, 0.373, 0.341, 1.0) } else { with_a(self.pal.text, 0.22) });
        rt.FillEllipse(&e(6.0), b);
        b.SetColor(&col(0.0, 0.0, 0.0, 0.14));
        rt.DrawEllipse(&e(5.75), b, 0.5 * s, None);
        if hot {
            let x = 2.6 * s;
            b.SetColor(&col(0.30, 0.0, 0.0, if self.press == Some(Hit::Close) { 0.85 } else { 0.62 }));
            rt.DrawLine(pt(c.X - x, c.Y - x), pt(c.X + x, c.Y + x), b, 1.2 * s, &self.g.round);
            rt.DrawLine(pt(c.X - x, c.Y + x), pt(c.X + x, c.Y - x), b, 1.2 * s, &self.g.round);
        }
    }

    unsafe fn text(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, r: &D2D_RECT_F, t: &str, f: &IDWriteTextFormat, c: D2D1_COLOR_F) {
        let v: Vec<u16> = t.encode_utf16().collect();
        b.SetColor(&c);
        rt.DrawText(&v, f, r, b, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }

    unsafe fn paint_page(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, rows: &[Row], places: &[(D2D_RECT_F, D2D_RECT_F)]) {
        let s = self.s;
        let pal = &self.pal;
        let c = settings::colors(pal);
        let (head, body) = title(self.step);
        self.text(rt, b, &rf(20.0 * s, 262.0 * s, (W - 20.0) * s, 294.0 * s), head, &self.f.title, pal.text);
        for (k, l) in body.lines().enumerate() {
            let y = (295.0 + k as f32 * 18.0) * s;
            self.text(rt, b, &rf(20.0 * s, y, (W - 20.0) * s, y + 18.0 * s), l, &self.f.body, pal.text2);
        }
        let (Some((first, _)), Some((last, _))) = (places.first(), places.last()) else { return };
        let card = rf(first.left, first.top, last.right, last.bottom);
        let rad = crate::ui::radii::SETTINGS_GROUP * s;
        b.SetColor(&c.card);
        rt.FillRoundedRectangle(&rr(card.left, card.top, card.right, card.bottom, rad), b);
        b.SetColor(&c.card_edge);
        rt.DrawRoundedRectangle(&rr(card.left + 0.5, card.top + 0.5, card.right - 0.5, card.bottom - 0.5, rad - 0.5), b, 1.0, None);
        for (k, (row, (r, ctl))) in rows.iter().zip(places).enumerate() {
            if k > 0 {
                b.SetColor(&c.line);
                rt.FillRectangle(&rf(r.left + 14.0 * s, r.top, r.right - 14.0 * s, r.top + s.round().max(1.0)), b);
            }
            let tr = rf(r.left + 14.0 * s, r.top, ctl.left - 8.0 * s, r.bottom);
            if row.note.is_empty() {
                self.text(rt, b, &tr, row.label, &self.f.label, pal.text);
            } else {
                let mid = (r.top + r.bottom) / 2.0;
                self.text(rt, b, &rf(tr.left, mid - 17.0 * s, tr.right, mid + 1.0 * s), row.label, &self.f.label, pal.text);
                self.text(rt, b, &rf(tr.left, mid + 1.0 * s, tr.right, mid + 17.0 * s), row.note, &self.f.note, pal.text2);
            }
            self.paint_control(rt, b, k, row, ctl, &c);
        }
    }

    unsafe fn paint_control(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, i: usize, row: &Row, r: &D2D_RECT_F, c: &settings::Colors) {
        let s = self.s;
        let pal = &self.pal;
        match &row.kind {
            Kind::Pics(sel) => {
                for (k, label) in Pics::Appearance.labels().iter().enumerate() {
                    let p = settings::pic_rect(r, k, s);
                    pictures::draw(&self.g, rt, b, pal, Pics::Appearance, k, &p, &self.f.icon, s);
                    let on = k == *sel;
                    let (grow, wide) = if on { (2.5 * s, 2.5 * s) } else { (0.0, 1.0) };
                    b.SetColor(&if on { pal.accent } else { c.line });
                    rt.DrawRoundedRectangle(&rr(p.left - grow, p.top - grow, p.right + grow, p.bottom + grow, 7.0 * s + grow), b, wide, None);
                    let lr = rf(p.left - 7.0 * s, p.bottom + 3.0 * s, p.right + 7.0 * s, p.bottom + 18.0 * s);
                    let (f, fg) = if on { (&self.f.pic_sel, pal.text) } else { (&self.f.pic, pal.text2) };
                    self.text(rt, b, &lr, label, f, fg);
                }
            }
            Kind::Swatches(sel) => {
                for (k, a) in crate::config::Accent::SWATCHES.iter().enumerate() {
                    settings::draw_swatch(rt, b, &settings::swatch_rect(r, k, s), *a, k == *sel, pal, s);
                }
            }
            Kind::Slider(v, lo, hi) => {
                slider::draw_inline(rt, b, r, *v, true, c.control, pal, s);
                let w = self.g.measure(&self.f.note, lo);
                self.text(rt, b, &rf(r.left - 15.0 * s - w - 1.0, r.top - 4.0 * s, r.left - 13.0 * s, r.bottom + 4.0 * s), lo, &self.f.note, pal.text2);
                self.text(rt, b, &rf(r.right + 15.0 * s, r.top - 4.0 * s, r.right + (END_W + 14.0) * s, r.bottom + 4.0 * s), hi, &self.f.note, pal.text2);
            }
            Kind::Seg(labels, sel) => {
                let label = |l: &str, lr: &D2D_RECT_F| self.text(rt, b, lr, l, &self.f.seg, pal.text);
                segmented::draw_inset(rt, b, r, labels, *sel, (c.control, c.raised, c.line), &label, s);
            }
            Kind::Switch(_) => {
                let f = self.sw.get(i).copied().unwrap_or(self.sw[0]);
                switch::draw(rt, b, r, switch::State { on: f.on, press: f.press, pending: false, enabled: true }, pal, s);
            }
            Kind::Busy => {
                // (Still, as in System Settings: nothing ticks while Windows waits for the user.)
                let (cx, cy) = wg::center(r);
                wg::spinner::draw(rt, b, &self.g, cx, cy, 8.0 * s, 0, pal, s);
            }
        }
    }

    unsafe fn paint_footer(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush) {
        let s = self.s;
        let pal = &self.pal;
        let buttons = self.buttons();
        for (hit, r, label) in &buttons {
            let down = self.press == Some(*hit) && self.hover == Some(*hit);
            let main = *hit == Hit::Next && self.active;
            let fg = wg::button::draw_capsule(rt, b, r, main, true, down, pal, s);
            if self.hover == Some(*hit) && !main && !down {
                b.SetColor(&with_a(pal.text, 0.04));
                rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, (r.bottom - r.top) / 2.0), b);
            }
            self.text(rt, b, r, label, &self.f.btn, fg);
        }
        // The steps: a dot each, the current one a longer one that glides.
        let Some((_, r, _)) = buttons.last() else { return };
        let cy = (r.top + r.bottom) / 2.0;
        let x0 = (W / 2.0 - (STEPS as f32 - 1.0) * 8.0) * s;
        for k in 0..STEPS {
            b.SetColor(&with_a(pal.text, 0.20));
            rt.FillEllipse(&D2D1_ELLIPSE { point: pt(x0 + k as f32 * 16.0 * s, cy), radiusX: 3.0 * s, radiusY: 3.0 * s }, b);
        }
        let x = x0 + self.a.dot.x * 16.0 * s;
        b.SetColor(&pal.accent);
        rt.FillRoundedRectangle(&rr(x - 7.0 * s, cy - 3.0 * s, x + 7.0 * s, cy + 3.0 * s, 3.0 * s), b);
    }

    unsafe fn paint_focus(&self, rt: &ID2D1RenderTarget, b: &ID2D1SolidColorBrush, places: &[(D2D_RECT_F, D2D_RECT_F)]) {
        let s = self.s;
        let Some(hit) = self.focus else { return };
        let r = match hit {
            Hit::Row(k) => places.get(k).map(|p| inflate(&p.1, 3.0 * s)),
            _ => self.buttons().iter().find(|b| b.0 == hit).map(|b| b.1),
        };
        if let Some(r) = r {
            let rad = if matches!(hit, Hit::Row(_)) { ((r.bottom - r.top) / 2.0).min(10.0 * s) } else { (r.bottom - r.top) / 2.0 };
            wg::focus_ring(rt, b, &r, rad, &self.pal, s);
        }
    }
}

/// The window's corners.
const RADIUS: f32 = crate::ui::radii::ALERT;

pub(super) fn inflate(r: &D2D_RECT_F, d: f32) -> D2D_RECT_F {
    rf(r.left - d, r.top - d, r.right + d, r.bottom + d)
}
