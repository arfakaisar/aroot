//! The Reminders widget (vault: HIG Widgets): the open tasks of a Markdown note, each with a
//! circle that ticks it.

use super::draw::{text, Fonts, PAD, SIDE2};
use super::look::Ink;
use super::*;
use crate::features::tasks::{List, State, Task};

/// The first row's top and a row's height, DIP (HIG: targets of at least 28 on a Mac).
const TOP: f32 = 36.0;
const ROW: f32 = 28.0;
/// The circle's radius.
const R: f32 = 7.5;

/// Rows in a widget of `size`.
fn rows(size: DeskSize) -> usize {
    if size.span().1 > 1 {
        10
    } else {
        4
    }
}

/// Tasks shown: when not all fit, the last row counts the rest.
fn visible(size: DeskSize, open: usize) -> usize {
    let n = rows(size);
    if open > n {
        n - 1
    } else {
        open
    }
}

/// The task whose circle is at (x, y) DIP of the body (`open` = how many there are).
pub(super) fn circle_at(size: DeskSize, open: usize, x: f32, y: f32) -> Option<usize> {
    let i = ((y - TOP) / ROW).floor();
    (i >= 0.0 && (i as usize) < visible(size, open) && (PAD - 8.0..PAD + 2.0 * R + 5.0).contains(&x)).then_some(i as usize)
}

/// This widget's tasks as last read.
pub(super) fn of<'a>(opt: &DeskOpt, data: &'a Data) -> Option<&'a List> {
    data.tasks.iter().find(|(f, _)| *f == opt.file).map(|(_, l)| l.as_ref())
}

/// `t` was ticked here and the note's new reading isn't in yet.
pub(super) fn ticked(opt: &DeskOpt, data: &Data, t: &Task) -> bool {
    data.ticked.iter().any(|(f, x)| *f == opt.file && x == t)
}

/// The note's name without its folder and ending.
pub(super) fn note_name(file: &str) -> &str {
    std::path::Path::new(file).file_stem().and_then(|n| n.to_str()).unwrap_or(file)
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn reminders(g: &Gfx, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, f: &Fonts, ink: &Ink, s: f32, size: DeskSize, opt: &DeskOpt, data: &Data, button: Option<(usize, bool)>) {
    let p = PAD * s;
    let w = if size == DeskSize::Small { SIZE } else { SIDE2 } * s;
    let list = of(opt, data);
    let name = if opt.file.is_empty() { "Reminders" } else { note_name(&opt.file) };
    let open = list.filter(|l| l.state == State::Ok).map(|l| l.open.iter().filter(|t| !ticked(opt, data, t)).count());
    let count = open.map(|n| n.to_string()).unwrap_or_default();
    let cw = g.measure(&f.title, &count);
    text(rt, brush, &f.title, &fit_text(g, &f.title, name, w - 2.0 * p - cw - 8.0 * s), rf(p, 13.0 * s, w, 29.0 * s), ink.text);
    text(rt, brush, &f.title, &count, rf(w - p - cw - 1.0, 13.0 * s, w, 29.0 * s), ink.text2);
    let note = |t: &str| text(rt, brush, &f.sub, t, rf(p, (TOP + 2.0) * s, w - p, 146.0 * s), ink.text2);
    if opt.file.is_empty() {
        return note("Click to choose a note. Its open tasks (- [ ]) appear here.");
    }
    let Some(l) = list else { return };
    match l.state {
        State::Loading => return note("Loading…"),
        State::Missing => return note("The note isn’t there any more. Click to choose another."),
        State::Unreadable => return note("The note can’t be read right now."),
        State::Ok if l.open.is_empty() => return note(if l.done > 0 { "All done" } else { "No tasks in this note" }),
        State::Ok => {}
    }
    let shown = visible(size, l.open.len());
    let tx = p + (2.0 * R + 8.0) * s;
    for (i, t) in l.open.iter().take(shown).enumerate() {
        let cy = (TOP + (i as f32 + 0.5) * ROW) * s;
        let cx = p + R * s;
        let done = ticked(opt, data, t);
        let ring = |r: f32| D2D1_ELLIPSE { point: pt(cx, cy), radiusX: r * s, radiusY: r * s };
        if done {
            brush.SetColor(&ink.accent);
            rt.FillEllipse(&ring(R), brush);
            // The tick, in the colour today's number has on its disc.
            brush.SetColor(&ink.on_mark);
            let v = |x: f32, y: f32| pt(cx + x * s, cy + y * s);
            rt.DrawLine(v(-3.2, 0.2), v(-0.9, 2.6), brush, 1.6 * s, &g.round);
            rt.DrawLine(v(-0.9, 2.6), v(3.3, -2.6), brush, 1.6 * s, &g.round);
        } else {
            brush.SetColor(&ink.text3);
            rt.DrawEllipse(&ring(R - 0.6), brush, 1.2 * s, None);
            if button == Some((i, true)) {
                brush.SetColor(&ink.accent);
                rt.FillEllipse(&ring(R - 2.6), brush);
            }
        }
        let t = fit_text(g, &f.title, &t.text, w - p - tx);
        text(rt, brush, &f.title, &t, rf(tx, cy - ROW / 2.0 * s, w, cy + ROW / 2.0 * s), if done { ink.text3 } else { ink.text });
    }
    if l.open.len() > shown {
        let y = (TOP + shown as f32 * ROW) * s;
        text(rt, brush, &f.sub, &format!("{} more", l.open.len() - shown), rf(tx, y + 6.0 * s, w - p, y + ROW * s), ink.text2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circles_are_where_they_are_drawn() {
        for size in [DeskSize::Small, DeskSize::Medium, DeskSize::Large] {
            let n = rows(size);
            // The rows end inside the widget.
            assert!(TOP + n as f32 * ROW <= extent(1.0, size.span()).1 as f32 - 8.0);
            for i in 0..n {
                assert_eq!(circle_at(size, n, PAD + R, TOP + (i as f32 + 0.5) * ROW), Some(i));
            }
            // One more than fits: the last row counts the rest and ticks nothing.
            assert_eq!(circle_at(size, n + 1, PAD + R, TOP + (n as f32 - 0.5) * ROW), None);
            // The text, the name, under the last task.
            assert_eq!(circle_at(size, n, 60.0, TOP + 5.0), None);
            assert_eq!(circle_at(size, n, PAD + R, 20.0), None);
            assert_eq!(circle_at(size, 1, PAD + R, TOP + 1.5 * ROW), None);
        }
        assert_eq!(note_name(r"C:\Notes\To do.md"), "To do");
    }
}
