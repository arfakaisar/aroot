//! The drawing and its geometry: the field (circle, note, target chip), the list or message under
//! it, and what moves (no window: also used off-screen).

use super::*;
use crate::ui::motion;

/// The panel under the field.
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Panel {
    None,
    /// The targets, the current one highlighted.
    Targets,
    /// Something went wrong; the note is back in the field.
    Message(String),
    /// No target yet: the way to workflow.ini.
    Setup,
}

/// A saved note on its way out of the field (or waiting there until it is written).
pub(super) struct Ghost {
    pub layout: IDWriteTextLayout,
    /// Its top, from the field's top.
    pub top: f32,
    /// It leaves since then.
    pub since: Option<Instant>,
}

/// What a point of the window is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Part {
    Outside,
    Mark,
    Chip,
    Text,
    Row(usize),
    Inert,
}

/// A line of the note as it is drawn.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct NoteLine {
    /// First text position, and the last one a caret can take on this line.
    pub start: u32,
    pub end: u32,
    pub top: f32,
    pub height: f32,
}

pub(super) struct View {
    pub gfx: Gfx,
    pub pal: Palette,
    /// The field's palette: dark in both appearances, like Spotlight's.
    pub fpal: Palette,
    pub s: f32,
    pub surf: Surface,
    f_text: IDWriteTextFormat,
    f_chip: IDWriteTextFormat,
    f_key: IDWriteTextFormat,
    f_name: IDWriteTextFormat,
    f_sub: IDWriteTextFormat,
    f_hint: IDWriteTextFormat,
    f_glyph: IDWriteTextFormat,
    /// Height of one line of the note (px).
    line: f32,
    /// The note and its selection (UTF-16 indices; `caret` = the end that moves).
    pub text: String,
    pub sel: (u32, u32),
    pub caret: u32,
    pub caret_on: bool,
    pub focused: bool,
    /// The note laid out: for which text and width, and its height.
    lay: RefCell<Option<(String, u32, IDWriteTextLayout, f32)>>,
    /// First visible pixel of a note taller than the field.
    pub scroll: f32,
    pub targets: Vec<CaptureTarget>,
    /// The target chosen with Tab, the chip or the list; None = the prefix in the text, or the
    /// first one.
    pub pick: Option<usize>,
    /// The target shown now, and the one before it (its name and colour fade over).
    cur: usize,
    was: Option<(usize, Instant)>,
    pub panel: Panel,
    /// Field and panel height (px), chip width, the highlight's y in the list, the circle's fill.
    pub h: Spring,
    pub ph: Spring,
    chip: Spring,
    glide: Spring,
    fill: Spring,
    /// The check mark draws itself since then.
    pub check: Option<Instant>,
    /// Being written since then (it shows a spinner if that takes a moment).
    pub writing: Option<Instant>,
    pub ghost: Option<Ghost>,
    /// "Saved to <name>" since then.
    pub saved: Option<(String, Instant)>,
    shake: Option<Instant>,
    /// The part under the pointer.
    pub hot: Part,
    /// The window is up: changes move. Otherwise they are there at once.
    pub live: bool,
    pub w: f32,
    pub margin: f32,
}

/// Colours that tell the targets apart (the first one has the accent colour), like the lists in
/// Reminders.
const TINTS: [(u8, u8, u8); 7] = [(255, 159, 10), (48, 209, 88), (191, 90, 242), (255, 55, 95), (64, 200, 224), (255, 214, 10), (110, 120, 255)];

fn mix(a: D2D1_COLOR_F, b: D2D1_COLOR_F, k: f32) -> D2D1_COLOR_F {
    let m = |a: f32, b: f32| a + (b - a) * k;
    col(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// `C:\Users\me\Notes\Inbox.md` -> "Notes › Inbox".
fn short_path(file: &str) -> String {
    let p = std::path::Path::new(file);
    let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    match p.parent().and_then(|d| d.file_name()) {
        Some(d) => format!("{} \u{203A} {stem}", d.to_string_lossy()),
        None => stem,
    }
}

fn wide(t: &str) -> Vec<u16> {
    t.encode_utf16().collect()
}

impl View {
    pub(super) fn new(pal: Palette, s: f32) -> Result<View> {
        let gfx = crate::ui::dialog::shared_gfx()?;
        let surf = Surface::new(&gfx, 1, 1)?;
        let f = gfx.text_format(13.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        let mut v = View {
            pal,
            fpal: field_palette(&pal),
            s: 0.0,
            surf,
            f_text: f.clone(),
            f_chip: f.clone(),
            f_key: f.clone(),
            f_name: f.clone(),
            f_sub: f.clone(),
            f_hint: f.clone(),
            f_glyph: f,
            gfx,
            line: 0.0,
            text: String::new(),
            sel: (0, 0),
            caret: 0,
            caret_on: true,
            focused: true,
            lay: RefCell::new(None),
            scroll: 0.0,
            targets: Vec::new(),
            pick: None,
            cur: 0,
            was: None,
            panel: Panel::None,
            h: Spring::at(0.0),
            ph: Spring::at(0.0),
            chip: Spring::at(0.0),
            glide: Spring::at(0.0),
            fill: Spring::at(0.0),
            check: None,
            writing: None,
            ghost: None,
            saved: None,
            shake: None,
            hot: Part::Outside,
            live: false,
            w: 0.0,
            margin: 0.0,
        };
        v.set_scale(s)?;
        Ok(v)
    }

    pub(super) fn set_palette(&mut self, pal: Palette) {
        self.pal = pal;
        self.fpal = field_palette(&pal);
    }

    pub(super) fn set_scale(&mut self, s: f32) -> Result<()> {
        if (s - self.s).abs() < 0.001 {
            return Ok(());
        }
        let g = &self.gfx;
        self.f_text = g.text_format_scaled(TEXT_PX * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_chip = g.text_format_scaled(13.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_key = g.text_format_scaled(11.0 * s, s, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        self.f_name = g.text_format_scaled(14.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_sub = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_hint = g.text_format_scaled(12.0 * s, s, DWRITE_FONT_WEIGHT_NORMAL)?;
        self.f_glyph = g.icon_format((16.0 * s).round())?;
        unsafe {
            self.f_text.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            self.f_text.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            self.f_key.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            self.f_hint.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
        }
        self.s = s;
        self.margin = (SHADOW * s).ceil();
        self.w = (WIDTH * s).round();
        self.lay.replace(None);
        self.line = self.lay_out("Ag", 10_000.0).map_or(TEXT_PX * 1.35 * s, |(_, h)| h);
        self.settle();
        Ok(())
    }

    // ------------------------------------------------------------ geometry (pixels)

    /// Field left edge (surface x), with the shake.
    fn field_x(&self) -> f32 {
        self.margin + self.shake_dx().round()
    }

    fn shake_dx(&self) -> f32 {
        let Some(t0) = self.shake else { return 0.0 };
        let t = (t0.elapsed().as_secs_f32() / SHAKE).min(1.0);
        SHAKE_DX * self.s * (1.0 - t) * (t * SHAKE_CYCLES * std::f32::consts::TAU).sin()
    }

    pub(super) fn field(&self) -> D2D_RECT_F {
        let x = self.field_x();
        rf(x, self.margin, x + self.w, self.margin + self.h.x.round())
    }

    /// The field's corner: a capsule on one line, and the same corners when it grows.
    pub(super) fn field_r(&self) -> f32 {
        (FIELD_H * self.s / 2.0).round().min(self.h.x / 2.0)
    }

    pub(super) fn panel_rect(&self) -> D2D_RECT_F {
        let m = self.margin;
        let top = m + self.h.x.round() + (GAP * self.s).round();
        let w = if self.panel == Panel::Targets { (LIST_W * self.s).round() } else { self.w };
        rf(m + self.w - w, top, m + self.w, top + self.ph.x.round())
    }

    pub(super) fn panel_r(&self) -> f32 {
        (PANEL_R * self.s).min(self.ph.x / 2.0)
    }

    /// The height the panel's content needs.
    fn panel_need(&self) -> f32 {
        let s = self.s;
        match self.panel {
            Panel::None => 0.0,
            Panel::Targets => (self.targets.len().min(LIST_MAX) as f32 * (LIST_ROW * s).round() + 2.0 * PAD * s).round(),
            Panel::Message(_) => (48.0 * s).round(),
            Panel::Setup => ((LIST_ROW + 2.0 * PAD) * s).round(),
        }
    }

    /// Everything's height at the end of the motion under way, or now (the taller: the surface
    /// holds both).
    pub(super) fn tall(&self) -> f32 {
        let gap = |p: f32| if p > 0.0 { (GAP * self.s).round() + p } else { 0.0 };
        self.h.x.max(self.h.target).ceil() + gap(self.ph.x.max(self.ph.target).ceil())
    }

    /// The content's height at this moment.
    pub(super) fn shown_h(&self) -> f32 {
        self.h.x + if self.ph.x > 0.5 { (GAP * self.s).round() + self.ph.x } else { 0.0 }
    }

    /// The circle's centre and radius.
    fn mark(&self) -> (f32, f32, f32) {
        let s = self.s;
        (self.field_x() + MARK_X * s, self.margin + FIELD_H * s / 2.0, MARK_R * s)
    }

    /// A target's chip: its width around the name (px).
    fn chip_w(&self, i: usize) -> f32 {
        let Some(t) = self.targets.get(i) else { return 0.0 };
        let name = self.gfx.measure(&self.f_chip, &t.name).min(CHIP_MAX * self.s);
        (name + if self.targets.len() > 1 { 42.0 } else { 28.0 } * self.s).round()
    }

    pub(super) fn chip_rect(&self) -> D2D_RECT_F {
        let s = self.s;
        let ch = (CHIP_H * s).round();
        // As far from the end as from the top: its round end follows the field's.
        let gap = (FIELD_H * s - ch) / 2.0;
        let r = self.field_x() + self.w - gap;
        let t = (self.margin + gap).round();
        rf(r - self.chip.x, t, r, t + ch)
    }

    pub(super) fn text_x(&self) -> f32 {
        self.field_x() + TEXT_X * self.s
    }

    /// The note's width: up to the widest chip, so choosing another target never wraps it anew.
    pub(super) fn text_w(&self) -> f32 {
        let chip = (0..self.targets.len()).map(|i| self.chip_w(i)).fold(0.0, f32::max);
        let right = (FIELD_H - CHIP_H) / 2.0 * self.s;
        (self.w - TEXT_X * self.s - right - if chip > 0.0 { chip + 12.0 * self.s } else { 8.0 * self.s }).floor()
    }

    /// Room above the first line and under the last one.
    fn text_pad(&self) -> f32 {
        ((FIELD_H * self.s - self.line) / 2.0).round()
    }

    pub(super) fn text_top(&self) -> f32 {
        self.margin + self.text_pad() - self.scroll
    }

    pub(super) fn part_at(&self, x: f32, y: f32) -> Part {
        let hit = |r: &D2D_RECT_F| x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        if hit(&self.field()) {
            let (cx, cy, r) = self.mark();
            if (x - cx).hypot(y - cy) <= r + 6.0 * self.s {
                return Part::Mark;
            }
            if self.targets.len() > 1 && hit(&self.chip_rect()) {
                return Part::Chip;
            }
            let (l, w) = (self.text_x(), self.text_w());
            return if x >= l - 4.0 * self.s && x < l + w + 6.0 * self.s { Part::Text } else { Part::Inert };
        }
        let p = self.panel_rect();
        if self.ph.x <= 0.5 || !hit(&p) {
            return Part::Outside;
        }
        match self.panel {
            Panel::Targets => {
                let i = ((y - p.top - PAD * self.s) / (LIST_ROW * self.s).round()).floor() as i32;
                let n = i + self.list_first() as i32;
                if (0..LIST_MAX as i32).contains(&i) && (n as usize) < self.targets.len() {
                    Part::Row(n as usize)
                } else {
                    Part::Inert
                }
            }
            Panel::Setup => Part::Row(0),
            _ => Part::Inert,
        }
    }

    /// First row of a list longer than `LIST_MAX`: the current target stays in view.
    fn list_first(&self) -> usize {
        (self.cur + 1).saturating_sub(LIST_MAX)
    }

    fn glide_target(&self) -> f32 {
        (self.cur - self.list_first()) as f32 * (LIST_ROW * self.s).round()
    }

    // ------------------------------------------------------------ the note

    fn lay_out(&self, t: &str, w: f32) -> Option<(IDWriteTextLayout, f32)> {
        unsafe {
            let l = self.gfx.dw.CreateTextLayout(&wide(t), &self.f_text, w.max(1.0), 100_000.0).ok()?;
            let mut tm = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut tm).ok()?;
            Some((l, tm.height))
        }
    }

    /// The note laid out, and its height.
    pub(super) fn layout(&self) -> Option<(IDWriteTextLayout, f32)> {
        let w = self.text_w();
        if let Some((t, wb, l, h)) = &*self.lay.borrow() {
            if *wb == w.to_bits() && *t == self.text {
                return Some((l.clone(), *h));
            }
        }
        let (l, h) = self.lay_out(&self.text, w)?;
        self.lay.replace(Some((self.text.clone(), w.to_bits(), l.clone(), h)));
        Some((l, h))
    }

    pub(super) fn lines(&self) -> Vec<NoteLine> {
        let Some((l, _)) = self.layout() else { return Vec::new() };
        let mut n = 0u32;
        let mut lm = Vec::new();
        unsafe {
            let _ = l.GetLineMetrics(None, &mut n);
            lm.resize(n as usize, DWRITE_LINE_METRICS::default());
            let _ = l.GetLineMetrics(Some(&mut lm), &mut n);
        }
        let last = lm.len().saturating_sub(1);
        let (mut at, mut y) = (0u32, 0.0f32);
        let line = |(i, m): (usize, &DWRITE_LINE_METRICS)| {
            // (The position after a soft break belongs to the next line.)
            let len = match m.newlineLength {
                0 if i < last => m.length.saturating_sub(1),
                n => m.length - n,
            };
            let r = NoteLine { start: at, end: at + len, top: y, height: m.height };
            at += m.length;
            y += m.height;
            r
        };
        lm.iter().enumerate().map(line).collect()
    }

    /// The line the caret at `i` is on.
    pub(super) fn line_of(lines: &[NoteLine], i: u32) -> usize {
        lines.iter().rposition(|l| i >= l.start).unwrap_or(0)
    }

    /// Text position at `x` px into line `k`.
    pub(super) fn index_on(&self, lines: &[NoteLine], k: usize, x: f32) -> u32 {
        let (Some((l, _)), Some(n)) = (self.layout(), lines.get(k)) else { return 0 };
        tf::index_at(&l, x, n.top + n.height / 2.0).clamp(n.start, n.end.max(n.start))
    }

    /// Text position under a surface point.
    pub(super) fn index_at(&self, x: f32, y: f32) -> u32 {
        let lines = self.lines();
        let y = y - self.text_top();
        let k = lines.iter().position(|l| y < l.top + l.height).unwrap_or(lines.len().saturating_sub(1));
        self.index_on(&lines, k, x - self.text_x())
    }

    /// The caret's place in the note: x, top, height (px).
    pub(super) fn caret_at(&self) -> (f32, f32, f32) {
        let Some((l, _)) = self.layout() else { return (0.0, 0.0, self.line) };
        let (x, t, h) = tf::caret_pos(&l, self.caret);
        (x, t, if h > 0.0 { h } else { self.line })
    }

    /// The end of the selection that stays when it is extended.
    pub(super) fn anchor(&self) -> u32 {
        if self.caret == self.sel.0 {
            self.sel.1
        } else {
            self.sel.0
        }
    }

    /// A caret is drawn (and blinks): the field has the focus and nothing is selected.
    pub(super) fn caret_shown(&self) -> bool {
        self.focused && self.sel.0 == self.sel.1
    }

    /// Visible height of the note once the field has its height.
    fn text_room(&self) -> f32 {
        self.h.target - 2.0 * self.text_pad()
    }

    pub(super) fn max_scroll(&self) -> f32 {
        let h = self.layout().map_or(self.line, |l| l.1);
        let d = h - self.text_room();
        // (Rounded heights: less than a pixel is nothing to scroll.)
        if d > 1.5 {
            d
        } else {
            0.0
        }
    }

    /// Keep the caret's line in view.
    fn show_caret(&mut self) {
        let (_, t, h) = self.caret_at();
        let room = self.text_room();
        if t < self.scroll {
            self.scroll = t;
        } else if t + h > self.scroll + room {
            self.scroll = t + h - room;
        }
        self.scroll = self.scroll.clamp(0.0, self.max_scroll());
    }

    // ------------------------------------------------------------ state

    /// The prefix in the note counts (no target was chosen by hand): its target, and the bytes
    /// it takes.
    pub(super) fn prefix(&self) -> Option<(usize, usize)> {
        if self.pick.is_some() {
            return None;
        }
        crate::features::capture::prefix(&self.targets, &self.text)
    }

    /// Where the note goes, and what of it is written; None = nothing to save.
    pub(super) fn entry(&self) -> Option<(&CaptureTarget, &str)> {
        let body = &self.text[self.prefix().map_or(0, |p| p.1)..];
        let t = self.targets.get(self.cur)?;
        (!body.trim().is_empty()).then_some((t, body))
    }

    pub(super) fn current(&self) -> usize {
        self.cur
    }

    /// The note, its selection or the target changed: everything goes to where it belongs now.
    pub(super) fn sync(&mut self) {
        let n = self.targets.len();
        self.pick = self.pick.filter(|&p| p < n);
        let cur = self.pick.or_else(|| self.prefix().map(|p| p.0)).unwrap_or(0);
        if cur != self.cur {
            self.was = (self.live && self.cur < n).then(|| (self.cur, Instant::now()));
            self.cur = cur;
        }
        self.chip.set(self.chip_w(cur));
        let h = self.layout().map_or(self.line, |l| l.1).max(self.line);
        let extra = (h - self.line).min((LINES_MAX - 1.0) * self.line);
        self.h.set((FIELD_H * self.s + extra).round());
        if self.ph.target > 0.0 {
            self.ph.set(self.panel_need());
        }
        self.glide.set(self.glide_target());
        self.show_caret();
        if !self.live || crate::ui::appearance::reduce_motion() {
            self.arrive();
        }
    }

    /// Everything where it goes, at once.
    fn arrive(&mut self) {
        for sp in [&mut self.h, &mut self.ph, &mut self.chip, &mut self.glide] {
            *sp = Spring::at(sp.target);
        }
        if self.ph.x <= 0.5 {
            self.panel = Panel::None;
        }
    }

    /// Nothing under way any more (hidden, or a new scale).
    pub(super) fn settle(&mut self) {
        self.was = None;
        self.ghost = None;
        self.saved = None;
        self.check = None;
        self.writing = None;
        self.shake = None;
        self.fill = Spring::at(0.0);
        self.hot = Part::Outside;
        self.sync();
        self.arrive();
    }

    /// Open a panel under the field, or close it (it shrinks away with its content, `step`).
    pub(super) fn set_panel(&mut self, p: Panel) {
        if p == Panel::None {
            self.ph.set(0.0);
        } else {
            if self.ph.x < 0.5 {
                // It opens with the highlight in place.
                self.glide = Spring::at(self.glide_target());
            }
            self.panel = p;
            self.ph.set(self.panel_need());
        }
        if !self.live || crate::ui::appearance::reduce_motion() {
            self.arrive();
        }
    }

    /// The panel that is open (not one on its way out).
    pub(super) fn open_panel(&self) -> &Panel {
        if self.ph.target > 0.0 {
            &self.panel
        } else {
            &Panel::None
        }
    }

    /// The field's "nothing to save" shake (none with Reduce Motion).
    pub(super) fn refuse(&mut self) {
        if !crate::ui::appearance::reduce_motion() {
            self.shake = Some(Instant::now());
        }
    }

    /// The note was handed over: it stays in the field, dimmed, until it is written.
    pub(super) fn send(&mut self) {
        self.ghost = self.layout().map(|(layout, _)| {
            // (Without the prefix's colour: this one is drawn plain.)
            unsafe {
                let _ = layout.SetDrawingEffect(None, DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX });
            }
            Ghost { layout, top: self.text_top() - self.margin, since: None }
        });
        self.lay.replace(None);
        self.saved = None;
        self.writing = Some(Instant::now());
    }

    /// It is written: the circle fills, the check mark draws itself, the note leaves.
    pub(super) fn done(&mut self, name: &str) {
        let now = Instant::now();
        self.writing = None;
        self.fill.set(1.0);
        if !self.live || crate::ui::appearance::reduce_motion() {
            self.fill.x = 1.0;
        }
        self.check = Some(now);
        if let Some(g) = &mut self.ghost {
            g.since.get_or_insert(now);
        }
        self.saved = Some((name.to_string(), now));
    }

    /// The next note begins: the check mark and the words make room.
    pub(super) fn begin(&mut self) {
        self.saved = None;
        self.ghost = None;
        self.fill.set(0.0);
    }

    /// One frame of everything that moves. true = there is more.
    pub(super) fn step(&mut self, dt: f32) -> bool {
        if crate::ui::appearance::reduce_motion() {
            self.arrive();
        }
        let mut more = false;
        more |= self.h.step(motion::smooth(0.30), dt, 0.2);
        more |= self.ph.step(motion::smooth(0.30), dt, 0.2);
        more |= self.chip.step(motion::smooth(0.26), dt, 0.2);
        more |= self.glide.step(motion::smooth(0.20), dt, 0.2);
        more |= self.fill.step(motion::snappy(0.28), dt, 0.004);
        if self.ph.target == 0.0 && self.ph.x <= 0.5 {
            self.ph = Spring::at(0.0);
            self.panel = Panel::None;
        }
        // Timed parts: over, or one more frame.
        let mut runs = |t: Option<Instant>, d: f32| {
            let on = t.is_some_and(|t| t.elapsed().as_secs_f32() < d);
            more |= on;
            on
        };
        if !runs(self.was.map(|w| w.1), SWAP) {
            self.was = None;
        }
        if !runs(self.shake, SHAKE) {
            self.shake = None;
        }
        let leaving = self.ghost.as_ref().and_then(|g| g.since);
        if leaving.is_some() && !runs(leaving, LEAVE) {
            self.ghost = None;
        }
        runs(self.check, CHECK_AT + CHECK);
        runs(self.saved.as_ref().map(|s| s.1), WORDS_AT + WORDS);
        more
    }

    /// A spinner turns while a note is being written.
    pub(super) fn spinning(&self) -> bool {
        self.writing.is_some_and(|t| t.elapsed().as_secs_f32() < spinner::MAX_SECS)
    }

    // ------------------------------------------------------------ render

    /// A target's colour.
    fn tint(&self, i: usize, pal: &Palette) -> D2D1_COLOR_F {
        if i == 0 || pal.hc {
            return pal.accent;
        }
        let (r, g, b) = TINTS[(i - 1) % TINTS.len()];
        col(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0)
    }

    /// The current target's colour, coming over from the one before.
    fn tint_now(&self) -> D2D1_COLOR_F {
        let to = self.tint(self.cur, &self.fpal);
        match &self.was {
            Some((w, t)) => mix(self.tint(*w, &self.fpal), to, ease_out(t.elapsed().as_secs_f32() / SWAP)),
            None => to,
        }
    }

    /// Draw into the surface. `k` scales around the content's centre (open/close motion);
    /// `backdrop` paints a stand-in wallpaper (PNG checks only).
    pub(super) fn render(&mut self, k: f32, backdrop: bool) {
        let m = self.margin;
        let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&col(0.0, 0.0, 0.0, 0.0)));
            if backdrop {
                let (a, b) = if self.pal.dark { (col(0.10, 0.16, 0.30, 1.0), col(0.30, 0.12, 0.26, 1.0)) } else { (col(0.62, 0.78, 0.95, 1.0), col(0.96, 0.80, 0.70, 1.0)) };
                if let Some(br) = linear(&rt, pt(0.0, 0.0), pt(self.surf.w as f32, self.surf.h as f32), &[(0.0, a), (1.0, b)]) {
                    rt.FillRectangle(&rf(0.0, 0.0, self.surf.w as f32, self.surf.h as f32), &br);
                }
                set_sim_backdrop(Some(mix(a, b, 0.5)));
            }
            if (k - 1.0).abs() > 0.0005 {
                rt.SetTransform(&Matrix3x2::scale_around(k, k, Vector2 { X: m + self.w / 2.0, Y: m + self.shown_h() / 2.0 }));
            }
            if let Ok(brush) = rt.CreateSolidColorBrush(&self.pal.text, None) {
                self.draw_field(&rt, &brush);
                if self.ph.x > 0.5 {
                    self.draw_panel(&rt, &brush);
                }
            }
            rt.SetTransform(&Matrix3x2::identity());
            let _ = rt.EndDraw(None, None);
        }
        if backdrop {
            set_sim_backdrop(None);
        }
    }

    unsafe fn draw_field(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let fp = &self.fpal;
        let f = self.field();
        dark_glass(&self.gfx, rt, f, self.field_r(), s, fp);
        self.draw_mark(rt, brush);
        if !self.targets.is_empty() {
            self.draw_chip(rt, brush);
        }
        let (x, top, w) = (self.text_x(), self.text_top(), self.text_w());
        // A note longer than the field fades out at its edges.
        let area = rf(x - 2.0 * s, f.top + 2.0 * s, x + w + 6.0 * s, (f.bottom - 2.0 * s).max(f.top + 2.0 * s));
        rt.PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED);
        let max = self.max_scroll();
        let edges = if max > 0.0 { self.edges(rt, &area, max) } else { None };
        if let Some(b) = edges {
            let p = D2D1_LAYER_PARAMETERS {
                contentBounds: area,
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(b.cast().ok()),
                layerOptions: D2D1_LAYER_OPTIONS_NONE,
            };
            rt.PushLayer(&p, None);
            drop(std::mem::ManuallyDrop::into_inner(p.opacityBrush));
            self.draw_inside(rt, brush, x, top, w);
            rt.PopLayer();
        } else {
            self.draw_inside(rt, brush, x, top, w);
        }
        rt.PopAxisAlignedClip();
        // Tab chooses the target: said beside it while there is a choice and nothing is typed.
        if self.targets.len() > 1 && self.text.is_empty() && self.ghost.is_none() && self.saved.is_none() {
            let (kw, kh, cy) = (32.0 * s, 20.0 * s, self.margin + FIELD_H * s / 2.0);
            let r = (self.chip_rect().left - 10.0 * s).round();
            self.draw_key(rt, brush, "Tab", &rf(r - kw, cy - kh / 2.0, r, cy + kh / 2.0), fp.text2);
        }
        // Its scroll bar.
        if max > 0.0 {
            let (t, b) = (f.top + 14.0 * s, f.bottom - 14.0 * s);
            let room = self.text_room();
            let th = ((b - t) * room / (room + max)).max(20.0 * s);
            let y = t + (b - t - th) * (self.scroll / max).clamp(0.0, 1.0);
            let r = x + w + 5.0 * s;
            brush.SetColor(&with_a(fp.text, 0.32));
            rt.FillRoundedRectangle(&rr(r - 3.0 * s, y, r, y + th, 1.5 * s), brush);
        }
    }

    /// The fade at the edges behind which there is more of the note.
    unsafe fn edges(&self, rt: &ID2D1RenderTarget, area: &D2D_RECT_F, max: f32) -> Option<ID2D1LinearGradientBrush> {
        let h = (area.bottom - area.top).max(1.0);
        let k = (22.0 * self.s / h).min(0.5);
        // Clear at the very edge as soon as a line's worth is hidden behind it.
        let shut = |hidden: f32| col(0.0, 0.0, 0.0, 1.0 - (hidden / self.line).clamp(0.0, 1.0));
        let full = col(0.0, 0.0, 0.0, 1.0);
        linear(rt, pt(0.0, area.top), pt(0.0, area.bottom), &[(0.0, shut(self.scroll)), (k, full), (1.0 - k, full), (1.0, shut(max - self.scroll))])
    }

    /// The note, the one that is leaving, or the words that stand in for it.
    unsafe fn draw_inside(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, x: f32, top: f32, w: f32) {
        let s = self.s;
        let fp = &self.fpal;
        let still = crate::ui::appearance::reduce_motion();
        if let Some(g) = &self.ghost {
            let e = g.since.map_or(0.0, |t| ease_in_out(t.elapsed().as_secs_f32() / LEAVE));
            let dy = if still { 0.0 } else { -14.0 * s * e };
            brush.SetColor(&with_a(fp.text, fp.text.a * 0.55 * (1.0 - e)));
            rt.DrawTextLayout(pt(x, self.margin + g.top + dy), &g.layout, brush, TEXT_OPTIONS);
        }
        let empty = self.text.is_empty();
        // One line of the note's text at `y`, moved right by `dx`.
        let line = |t: &str, dx: f32, y: f32| {
            let r = rf(x + dx, y, x + w, y + self.line);
            rt.DrawText(&wide(&fit_text(&self.gfx, &self.f_text, t, w - dx)), &self.f_text, &r, brush, TEXT_OPTIONS, DWRITE_MEASURING_MODE_NATURAL);
        };
        if let Some((name, t0)) = &self.saved {
            let a = ease_out((t0.elapsed().as_secs_f32() - WORDS_AT) / WORDS);
            if empty && a > 0.0 {
                brush.SetColor(&with_a(fp.text2, fp.text2.a * a));
                line(&format!("Saved to {name}"), 0.0, top + if still { 0.0 } else { 6.0 * s * (1.0 - a) });
            }
        } else if empty && self.ghost.is_none() {
            brush.SetColor(&fp.text2);
            line("Quick Capture", (2.0 * s).round().max(1.0) + 1.0, top);
        }
        if let Some((l, _)) = self.layout() {
            self.draw_note(rt, brush, &l, x, top);
        }
    }

    /// The note: its selection, the text (a prefix that counts in its target's colour), the caret.
    unsafe fn draw_note(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, l: &IDWriteTextLayout, x: f32, top: f32) {
        let fp = &self.fpal;
        let (a, b) = (self.sel.0.min(self.sel.1), self.sel.0.max(self.sel.1));
        if a != b {
            let mut n = 0u32;
            let _ = l.HitTestTextRange(a, b - a, x, top, None, &mut n);
            let mut m = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
            if l.HitTestTextRange(a, b - a, x, top, Some(&mut m), &mut n).is_ok() {
                let hl = crate::ui::appearance::highlight(fp.accent, fp.dark);
                brush.SetColor(&with_a(hl, if self.focused { 0.36 } else { 0.18 }));
                for r in &m {
                    // (A selected line end shows as a sliver.)
                    rt.FillRectangle(&rf(r.left, r.top, r.left + r.width.max(4.0 * self.s), r.top + r.height), brush);
                }
            }
        }
        let _ = l.SetDrawingEffect(None, DWRITE_TEXT_RANGE { startPosition: 0, length: u32::MAX });
        if let Some((i, bytes)) = self.prefix() {
            if let Ok(b) = rt.CreateSolidColorBrush(&self.tint(i, fp), None) {
                let n = self.text[..bytes].encode_utf16().count() as u32;
                let _ = l.SetDrawingEffect(&b, DWRITE_TEXT_RANGE { startPosition: 0, length: n });
            }
        }
        brush.SetColor(&fp.text);
        rt.DrawTextLayout(pt(x, top), l, brush, TEXT_OPTIONS);
        // (Not over the words that stand in the empty field for a moment after a save.)
        let taken = self.text.is_empty() && (self.ghost.is_some() || self.saved.is_some());
        if self.caret_shown() && self.caret_on && !taken {
            let (cx, cy, ch) = self.caret_at();
            let w = (2.0 * self.s).round().max(1.0);
            let x = (x + cx).round();
            brush.SetColor(&fp.accent);
            rt.FillRectangle(&rf(x, (top + cy).round(), x + w, (top + cy + ch).round()), brush);
        }
    }

    /// The circle of the task to come, in its target's colour: it fills and gets its check mark
    /// when the note is written.
    unsafe fn draw_mark(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let fp = &self.fpal;
        let (cx, cy, r) = self.mark();
        let tint = if self.targets.is_empty() { fp.text2 } else { self.tint_now() };
        if let Some(t0) = self.writing.filter(|t| t.elapsed().as_secs_f32() >= SPIN_AFTER) {
            spinner::draw(rt, brush, &self.gfx, cx, cy, r, spinner::step_at(t0.elapsed().as_millis()), fp, s);
            return;
        }
        let round = |r: f32| D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r, radiusY: r };
        let k = self.fill.x.clamp(0.0, 1.2);
        let w = 1.75 * s;
        let typed = !self.text.trim().is_empty();
        // Quiet while there is nothing to save, clear once there is.
        let ring = if fp.hc || typed || k > 0.0 { 1.0 } else { 0.62 };
        brush.SetColor(&with_a(tint, tint.a * ring));
        rt.DrawEllipse(&round(r - w / 2.0), brush, w, None);
        if self.hot == Part::Mark && typed && k <= 0.0 {
            brush.SetColor(&with_a(tint, 0.28));
            rt.FillEllipse(&round(r - w), brush);
        }
        if k <= 0.0 {
            return;
        }
        brush.SetColor(&with_a(tint, tint.a * k.min(1.0)));
        rt.FillEllipse(&round(r * (0.55 + 0.45 * k)), brush);
        let Some(t0) = self.check else { return };
        let p = if crate::ui::appearance::reduce_motion() { 1.0 } else { ease_in_out((t0.elapsed().as_secs_f32() - CHECK_AT) / CHECK) };
        let u = r / 10.0;
        let pts = [(cx - 4.4 * u, cy + 0.3 * u), (cx - 1.3 * u, cy + 3.5 * u), (cx + 4.6 * u, cy - 3.6 * u)];
        // Dark on a light colour (yellow), white on the others.
        let light = crate::ui::appearance::luminance(tint.r, tint.g, tint.b) > 0.6;
        let ink = if fp.hc {
            fp.on_accent
        } else if light {
            col(0.0, 0.0, 0.0, 0.85)
        } else {
            col(1.0, 1.0, 1.0, 1.0)
        };
        brush.SetColor(&with_a(ink, ink.a * k.min(1.0)));
        let len = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0).hypot(b.1 - a.1);
        let (l1, l2) = (len(pts[0], pts[1]), len(pts[1], pts[2]));
        let mut left = p * (l1 + l2);
        for (a, b, l) in [(pts[0], pts[1], l1), (pts[1], pts[2], l2)] {
            if left <= 0.0 {
                break;
            }
            let q = (left / l).min(1.0);
            rt.DrawLine(pt(a.0, a.1), pt(a.0 + (b.0 - a.0) * q, a.1 + (b.1 - a.1) * q), brush, 2.0 * s, &self.gfx.round);
            left -= l;
        }
    }

    /// Where the note goes: the target's name, and the two small arrows of a pop-up button when
    /// there is a choice.
    unsafe fn draw_chip(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let fp = &self.fpal;
        let r = self.chip_rect();
        let many = self.targets.len() > 1;
        let lit = many && (self.hot == Part::Chip || *self.open_panel() == Panel::Targets);
        let rad = (r.bottom - r.top) / 2.0;
        brush.SetColor(&if fp.hc { fp.control } else { with_a(fp.text, if lit { 0.24 } else { 0.15 }) });
        rt.FillRoundedRectangle(&rr(r.left, r.top, r.right, r.bottom, rad), brush);
        if fp.hc {
            brush.SetColor(&fp.text);
            rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, rad - 0.5), brush, 1.0, None);
        }
        let x1 = r.right - if many { 24.0 } else { 12.0 } * s;
        rt.PushAxisAlignedClip(&rf(r.left, r.top, x1.max(r.left), r.bottom), D2D1_ANTIALIAS_MODE_ALIASED);
        let name = |i: usize, a: f32, dy: f32| {
            let Some(t) = self.targets.get(i) else { return };
            brush.SetColor(&with_a(fp.text, fp.text.a * a));
            let v = wide(&fit_text(&self.gfx, &self.f_chip, &t.name, CHIP_MAX * s + 1.0));
            rt.DrawText(&v, &self.f_chip, &rf(r.left + 14.0 * s, r.top + dy, x1 + 200.0 * s, r.bottom + dy), brush, TEXT_OPTIONS, DWRITE_MEASURING_MODE_NATURAL);
        };
        match self.was {
            Some((w, t)) => {
                // One down the list comes from below, one up from above.
                let k = ease_out(t.elapsed().as_secs_f32() / SWAP);
                let far = if crate::ui::appearance::reduce_motion() { 0.0 } else { 9.0 * s };
                let from = if self.cur > w { far } else { -far };
                name(w, 1.0 - k, -from * k);
                name(self.cur, k, from * (1.0 - k));
            }
            None => name(self.cur, 1.0, 0.0),
        }
        rt.PopAxisAlignedClip();
        if many {
            let (cx, cy) = (r.right - 14.0 * s, (r.top + r.bottom) / 2.0);
            let (dx, dy, gap) = (3.2 * s, 3.0 * s, 2.0 * s);
            brush.SetColor(&with_a(fp.text, fp.text.a * 0.75));
            for d in [-1.0f32, 1.0] {
                let tip = pt(cx, cy + d * (gap + dy));
                rt.DrawLine(pt(cx - dx, cy + d * gap), tip, brush, 1.5 * s, &self.gfx.round);
                rt.DrawLine(tip, pt(cx + dx, cy + d * gap), brush, 1.5 * s, &self.gfx.round);
            }
        }
    }

    /// A key's name in its cap.
    unsafe fn draw_key(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, t: &str, r: &D2D_RECT_F, c: D2D1_COLOR_F) {
        brush.SetColor(&with_a(c, c.a * 0.6));
        rt.DrawRoundedRectangle(&rr(r.left + 0.5, r.top + 0.5, r.right - 0.5, r.bottom - 0.5, 5.0 * self.s), brush, 1.0, None);
        brush.SetColor(&c);
        rt.DrawText(&wide(t), &self.f_key, r, brush, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
    }

    unsafe fn draw_panel(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush) {
        let s = self.s;
        let pal = &self.pal;
        let r = self.panel_rect();
        draw_glass(&self.gfx, rt, r, self.panel_r(), s, pal, pal.text_glass(true), true);
        // The content comes in once there is room for it.
        let a = ((self.ph.x / self.panel_need().max(1.0) - 0.35) / 0.5).clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let fade = |c: D2D1_COLOR_F| with_a(c, c.a * a);
        let write = |t: &str, f: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F| {
            brush.SetColor(&fade(c));
            rt.DrawText(&wide(&fit_text(&self.gfx, f, t, r.right - r.left)), f, &r, brush, TEXT_OPTIONS, DWRITE_MEASURING_MODE_NATURAL);
        };
        // Two lines in the row `t`..`b`, `x`.0 to `x`.1.
        let pair = |lines: (&str, &str), x: (f32, f32), t: f32, b: f32, c: (D2D1_COLOR_F, D2D1_COLOR_F)| {
            let mid = t + (b - t) * 0.54;
            write(lines.0, &self.f_name, rf(x.0, t + 4.0 * s, x.1, mid + s), c.0);
            write(lines.1, &self.f_sub, rf(x.0, mid - s, x.1, b - 4.0 * s), c.1);
        };
        rt.PushAxisAlignedClip(&rf(r.left, r.top + 1.0, r.right, (r.bottom - 1.0).max(r.top + 1.0)), D2D1_ANTIALIAS_MODE_ALIASED);
        let (x0, x1) = (r.left + PAD * s, r.right - PAD * s);
        let rad = crate::ui::radii::inner(PANEL_R, PAD) * s;
        // The second line on the highlight (a contrast theme dims nothing).
        let quiet = with_a(pal.on_accent, if pal.hc { 1.0 } else { 0.8 });
        // In line with the field's round box, as the words are with its text.
        let under_mark = |t: f32, b: f32| rf(r.left + (MARK_X - 14.0) * s, t, r.left + (MARK_X + 14.0) * s, b);
        match &self.panel {
            Panel::Targets => {
                let rh = (LIST_ROW * s).round();
                let first = self.list_first();
                let y0 = r.top + PAD * s;
                let hy = y0 + self.glide.x;
                brush.SetColor(&fade(pal.accent));
                rt.FillRoundedRectangle(&rr(x0, hy, x1, hy + rh, rad), brush);
                for (n, t) in self.targets.iter().enumerate().skip(first).take(LIST_MAX) {
                    let y = y0 + (n - first) as f32 * rh;
                    // Selected colours where the gliding highlight covers the row.
                    let on = (y - hy).abs() < rh / 2.0;
                    if self.hot == Part::Row(n) && !on && !pal.hc {
                        brush.SetColor(&fade(pal.hover));
                        rt.FillRoundedRectangle(&rr(x0, y, x1, y + rh, rad), brush);
                    }
                    let c = if on { (pal.on_accent, quiet) } else { (pal.text, pal.text2) };
                    let cy = y + rh / 2.0;
                    let dot = |r: f32| D2D1_ELLIPSE { point: pt(x0 + 22.0 * s, cy), radiusX: r, radiusY: r };
                    if on {
                        // A light rim keeps the dot apart from the highlight.
                        brush.SetColor(&fade(pal.on_accent));
                        rt.FillEllipse(&dot(7.0 * s), brush);
                    }
                    brush.SetColor(&fade(self.tint(n, pal)));
                    rt.FillEllipse(&dot(if on { 5.0 } else { 6.0 } * s), brush);
                    pair((&t.name, &short_path(&t.file)), (x0 + 42.0 * s, x1 - 62.0 * s), y, y + rh, c);
                    if !t.prefix.is_empty() {
                        // Its prefix as a key: typed first, it chooses this target.
                        let kw = (self.gfx.measure(&self.f_key, &t.prefix) + 12.0 * s).clamp(20.0 * s, 44.0 * s);
                        let kr = rf(x1 - 14.0 * s - kw, cy - 10.0 * s, x1 - 14.0 * s, cy + 10.0 * s);
                        self.draw_key(rt, brush, &t.prefix, &kr, fade(c.1));
                    }
                }
            }
            Panel::Message(m) => {
                write("\u{E7BA}", &self.f_glyph, under_mark(r.top, r.bottom), if pal.hc { pal.text } else { pal.orange });
                write(m, &self.f_name, rf(r.left + TEXT_X * s, r.top, x1 - 12.0 * s, r.bottom), pal.text);
            }
            Panel::Setup => {
                let (t, b) = (r.top + PAD * s, r.bottom - PAD * s);
                brush.SetColor(&fade(pal.accent));
                rt.FillRoundedRectangle(&rr(x0, t, x1, b, rad), brush);
                write("\u{E70B}", &self.f_glyph, under_mark(t, b), pal.on_accent);
                pair(("Choose where your notes go", "Add a line capture=prefix|name|file to workflow.ini"), (r.left + TEXT_X * s, x1 - 110.0 * s), t, b, (pal.on_accent, quiet));
                write("Open  Enter", &self.f_hint, rf(x1 - 110.0 * s, t, x1 - 14.0 * s, b), quiet);
            }
            Panel::None => {}
        }
        rt.PopAxisAlignedClip();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(text: &str, names: &[&str]) -> View {
        let mut v = View::new(Palette::new(true, 0.25, crate::config::Accent::Auto), 1.0).unwrap();
        v.targets = names.iter().map(|n| CaptureTarget { prefix: n[..1].to_lowercase(), name: n.to_string(), file: format!("C:\\Notes\\{n}.md") }).collect();
        v.text = text.into();
        v.sync();
        v
    }

    fn entry(v: &View) -> Option<(&str, &str)> {
        v.entry().map(|(t, b)| (t.name.as_str(), b))
    }

    #[test]
    fn the_prefix_and_the_hand_choose_the_target() {
        let mut v = view("w fix the door", &["Ideas", "Work"]);
        assert_eq!(v.current(), 1);
        assert_eq!(entry(&v), Some(("Work", "fix the door")));
        v.pick = Some(0);
        v.sync();
        assert_eq!(entry(&v), Some(("Ideas", "w fix the door")), "chosen by hand: the text is all text");
        let v = view("w  ", &["Ideas", "Work"]);
        assert_eq!((v.current(), entry(&v)), (1, None), "a prefix alone is nothing to save");
        assert_eq!(entry(&view("hello", &[])), None);
        // Fewer targets than before (workflow.ini changed): never one that is gone.
        let mut v = view("x", &["Ideas", "Work"]);
        v.pick = Some(1);
        v.targets.pop();
        v.sync();
        assert_eq!((v.pick, v.current()), (None, 0));
    }

    #[test]
    fn the_field_grows_with_the_note_and_then_scrolls() {
        let one = view("hello", &["Ideas"]);
        let two = view("hello\r\nthere", &["Ideas"]);
        assert_eq!(one.h.x, FIELD_H);
        assert!((two.h.x - one.h.x - one.line).abs() <= 1.0);
        assert_eq!(two.field_r(), one.field_r(), "the corners stay");
        assert_eq!((one.max_scroll(), two.max_scroll()), (0.0, 0.0));
        let mut long = view(&"line\r\n".repeat(30), &["Ideas"]);
        assert!(long.max_scroll() > 0.0);
        assert_eq!(long.scroll, 0.0);
        long.caret = 30 * 6;
        long.sync();
        assert!((long.scroll - long.max_scroll()).abs() < 1.0, "the caret's line is in view");
    }

    #[test]
    fn lines_know_their_carets() {
        let v = view("ab\r\n\r\ncd", &["Ideas"]);
        let lines = v.lines();
        assert_eq!(lines.iter().map(|l| (l.start, l.end)).collect::<Vec<_>>(), [(0, 2), (4, 4), (6, 8)]);
        assert_eq!(View::line_of(&lines, 2), 0);
        assert_eq!(View::line_of(&lines, 4), 1);
        assert_eq!(v.index_on(&lines, 0, 9_999.0), 2, "right of a line: before its end mark");
        assert_eq!(v.index_on(&lines, 1, 50.0), 4);
        assert_eq!(v.index_on(&lines, 2, -5.0), 6);
        // A line end at the end of the note opens an empty line with the caret on it.
        let mut v = view("ab\r\n", &["Ideas"]);
        v.caret = 4;
        assert_eq!(v.lines().len(), 2);
        assert!(v.caret_at().1 > 0.0);
        // A long line that wraps: the end of a row is not the start of the next one.
        let v = view(&"word ".repeat(40), &["Ideas"]);
        let lines = v.lines();
        assert!(lines.len() > 1);
        assert!(lines[0].end < lines[1].start);
    }

    #[test]
    fn paths_read_like_places() {
        assert_eq!(short_path("C:\\Users\\me\\Notes\\Inbox.md"), "Notes \u{203A} Inbox");
        assert_eq!(short_path("Inbox.md"), " \u{203A} Inbox".trim_start_matches(" \u{203A} "));
    }
}
