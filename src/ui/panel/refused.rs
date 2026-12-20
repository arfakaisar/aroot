//! The note under a Wi‑Fi / Bluetooth switch Windows refused: why, and Windows' page for it. In
//! the Wi‑Fi panel and the module's view it stands under the switch; in the module grid it is a
//! card of its own under the modules.

use super::*;

/// Callout (12 DIP) averages under 6 DIP per character.
const CHAR_W: f32 = 5.8;
const LINE: f32 = 16.0;

/// The note in lines for `w` DIP, without a last line of one short word: then the lines before
/// it are a little shorter. Pure: unit tested.
fn note_lines(text: &str, w: f32) -> Vec<String> {
    let max = (w / CHAR_W) as usize;
    let lines = bluetooth::wrap_words(text, max);
    let short = |l: &[String]| l.len() > 1 && l.last().is_some_and(|t| t.chars().count() < max / 3);
    if !short(&lines) {
        return lines;
    }
    (max / 2..max).rev().map(|m| bluetooth::wrap_words(text, m)).find(|l| l.len() == lines.len() && !short(l)).unwrap_or(lines)
}

impl Panel {
    fn refused(&self, wifi: bool) -> Option<Refusal> {
        if wifi {
            self.wifi_refused
        } else {
            self.bt_refused
        }
    }

    /// The note and its "Open Settings…" row at `y` in a view `w` wide; nothing without a note.
    pub(super) fn refused_note(&mut self, mut y: f32, w: f32, wifi: bool) -> f32 {
        let Some(r) = self.refused(wifi) else { return y };
        let s = self.s;
        for line in note_lines(&r.text(), w - 28.0) {
            self.text(rf(14.0 * s, y, w * s - 14.0 * s, y + LINE * s), line, Font::Small, true, Align::Left);
            y += LINE * s;
        }
        y = self.row(y + 2.0 * s, w, G_OPEN, "Open Settings…", refused_id(wifi));
        y + 6.0 * s
    }

    /// The module grid: a card under the modules for each switch refused.
    pub(super) fn refused_cards(&mut self, mut y: f32) -> f32 {
        let s = self.s;
        let (l, r) = (12.0 * s, CC_W * s - 12.0 * s);
        for wifi in [true, false] {
            let Some(note) = self.refused(wifi) else { continue };
            let lines = note_lines(&note.text(), CC_W - 48.0);
            let h = (9.0 + LINE * lines.len() as f32 + 2.0 + 28.0 + 4.0) * s;
            self.els.push(El::Card(rf(l, y, r, y + h)));
            let mut ty = y + 9.0 * s;
            for t in lines {
                self.text(rf(l + 12.0 * s, ty, r - 12.0 * s, ty + LINE * s), t, Font::Small, true, Align::Left);
                ty += LINE * s;
            }
            ty += 2.0 * s;
            self.els.push(El::Row { r: rf(l + 4.0 * s, ty, r - 4.0 * s, ty + 28.0 * s), id: refused_id(wifi) });
            self.text(rf(l + 12.0 * s, ty, r - 30.0 * s, ty + 28.0 * s), "Open Settings…", Font::Body, false, Align::Left);
            self.glyph(rf(r - 26.0 * s, ty, r - 10.0 * s, ty + 28.0 * s), G_OPEN, 12.0 * s, true);
            y += h + 10.0 * s;
        }
        y
    }

    /// "Open Settings…" was clicked.
    pub(super) fn refused_open(&self, wifi: bool) -> Option<Ext> {
        self.refused(wifi).map(|r| Ext::Uri(r.page()))
    }
}

fn refused_id(wifi: bool) -> u32 {
    if wifi {
        A_WIFI_REFUSED
    } else {
        A_BT_REFUSED
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_never_ends_in_one_short_word() {
        let text = "Couldn’t turn on Bluetooth. Airplane mode is on.";
        let lines = note_lines(text, CC_W - 48.0);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains(' '), "{lines:?}");
        assert_eq!(lines.join(" "), text);
        // One line stays one line.
        assert_eq!(note_lines("Couldn’t turn on Wi‑Fi.", CC_W - 48.0).len(), 1);
    }
}
