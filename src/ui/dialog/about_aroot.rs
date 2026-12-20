//! About Aroot: the icon, the name and version, and "Check for Updates" (ADR-031) with its
//! answer in the same window. Nothing is asked before the button (or Settings' row) is clicked.

use super::*;
use crate::system::update::{self, Outcome, Why};

/// The update part of the window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Upd {
    Idle,
    /// Since when (the spinner's clock).
    Checking(Instant),
    Done(Outcome),
}

const ICON: f32 = 96.0;
/// The window's top edge to the icon.
const TOP: f32 = 42.0;
const LABELS: [&str; 3] = ["Check for Updates", "Open Release Page", "Try Again"];
const LEGAL: &str = "Released under the MIT License.\nInterface font: Inter, SIL Open Font License 1.1.";

impl Upd {
    fn text(self) -> String {
        match self {
            Upd::Idle => "Updates are checked only when you ask.".into(),
            Upd::Checking(_) => "Checking for updates…".into(),
            Upd::Done(Outcome::UpToDate) => "Aroot is up to date.".into(),
            Upd::Done(Outcome::Available(v)) => format!("Aroot {v} is available. You have {}.", update::VERSION),
            Upd::Done(Outcome::Failed(why)) => match why {
                Why::Network => "Aroot couldn’t check for updates. Check your internet connection and try again.",
                Why::Busy => "GitHub isn’t answering more requests right now. Try again in a while.",
                Why::Answer => "Aroot couldn’t check for updates. Try again later.",
                Why::Game => "Aroot doesn’t check for updates while a game is running.",
            }
            .into(),
        }
    }

    fn button(self) -> (&'static str, Look) {
        match self {
            Upd::Idle | Upd::Done(Outcome::UpToDate) => (LABELS[0], Look::Normal),
            Upd::Checking(_) => (LABELS[0], Look::Disabled),
            Upd::Done(Outcome::Available(_)) => (LABELS[1], Look::Default),
            Upd::Done(Outcome::Failed(_)) => (LABELS[2], Look::Normal),
        }
    }

    /// What the button does now.
    pub(super) fn click(self) -> Out {
        match self {
            Upd::Checking(_) => Out::None,
            Upd::Done(Outcome::Available(_)) => Out::ReleasePage,
            _ => Out::CheckUpdates,
        }
    }

    /// Return presses the button only when it is the prominent one.
    pub(super) fn prominent(self) -> bool {
        matches!(self, Upd::Done(Outcome::Available(_)))
    }
}

/// Top edges of everything in the window, and its height.
struct Lay {
    h: f32,
    name: f32,
    version: f32,
    status: f32,
    /// Height kept for the status, whatever it says (the window never changes its size).
    status_h: f32,
    btn: D2D_RECT_F,
    legal: f32,
}

/// Start a check for the window `fg` (the button, or Settings' "Check for Updates…").
pub(super) fn start_check(fg: HWND) {
    let go = with_dlg(fg, |d| {
        let Body::Aroot { upd } = &mut d.body else { return false };
        if matches!(upd, Upd::Checking(_)) {
            return false;
        }
        *upd = Upd::Checking(Instant::now());
        if d.shown {
            d.redraw();
        }
        d.arm_spin();
        true
    });
    if go == Some(true) {
        update::check(fg, WM_DLG_UPDATE);
    }
}

impl Dlg {
    fn aroot_layout(&self) -> Lay {
        let s = self.s;
        let w = ABOUT_W * s;
        let height = |f: &IDWriteTextFormat, t: &str, w: f32| self.text(f, t, w).map(|t| t.h).unwrap_or(0.0);
        let name = (TOP + ICON + 12.0) * s;
        let version = name + height(&self.f.model, "Aroot", w) + 1.0 * s;
        let status = version + height(&self.f.sub, "Version", w) + 18.0 * s;
        let longest = [Why::Network, Why::Busy, Why::Answer, Why::Game].map(|y| Upd::Done(Outcome::Failed(y)).text());
        let status_h = longest.iter().map(|t| height(&self.f.sub, t, self.status_width())).fold(0.0, f32::max);
        let y = status + status_h + 14.0 * s;
        let bw = LABELS.iter().map(|l| self.gfx.measure(&self.f.btn, l)).fold(0.0, f32::max) + 36.0 * s;
        let btn = rf(((w - bw) / 2.0).round(), y.round(), ((w + bw) / 2.0).round(), (y + BTN_H * s).round());
        let legal = btn.bottom + 20.0 * s;
        let h = legal + height(&self.f.info, LEGAL, w - 32.0 * s) + 20.0 * s;
        Lay { h: h.ceil(), name, version, status, status_h, btn, legal }
    }

    fn status_width(&self) -> f32 {
        (ABOUT_W - 56.0) * self.s
    }

    pub(super) fn aroot_height(&self) -> f32 {
        self.aroot_layout().h
    }

    /// The icon at this scale, from the exe's own resources (once per scale).
    pub(super) fn load_own_icon(&mut self) {
        let key = (String::new(), self.icon_px(ICON));
        if !self.bitmaps.contains_key(&key) {
            let rt: ID2D1RenderTarget = (*self.surf.rt).clone();
            let b = icons::own(key.1).and_then(|p| icons::to_bitmap(&rt, &p));
            self.bitmaps.insert(key, b);
        }
    }

    pub(super) unsafe fn draw_aroot(&self, rt: &ID2D1RenderTarget, brush: &ID2D1SolidColorBrush, hits: &mut Vec<(Hit, D2D_RECT_F)>) {
        let Body::Aroot { upd } = &self.body else { return };
        let s = self.s;
        let w = self.w;
        self.window_body(rt, brush);
        self.traffic_lights(rt, brush, hits);
        let l = self.aroot_layout();
        let px = self.icon_px(ICON) as f32;
        let (ix, iy) = (((w - px) / 2.0).round(), (TOP * s).round());
        self.app_icon(rt, brush, "", rf(ix, iy, ix + px, iy + px), ICON);
        let line = |f: &IDWriteTextFormat, t: &str, pad: f32, y: f32, c: &D2D1_COLOR_F| {
            if let Some(t) = self.text(f, t, w - 2.0 * pad) {
                brush.SetColor(c);
                rt.DrawTextLayout(pt(pad, y.round()), &t.layout, brush, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        };
        line(&self.f.model, "Aroot", 0.0, l.name, &self.pal.text);
        line(&self.f.sub, &format!("Version {}", update::VERSION), 0.0, l.version, &self.pal.text2);
        // The status stands in the middle of the room kept for the longest one.
        let text = upd.text();
        let sw = self.status_width();
        let th = self.text(&self.f.sub, &text, sw).map(|t| t.h).unwrap_or(0.0);
        let y = l.status + (l.status_h - th) / 2.0;
        line(&self.f.sub, &text, (w - sw) / 2.0, y, &self.pal.text);
        if let Upd::Checking(t0) = upd {
            let tw = self.gfx.measure(&self.f.sub, &text);
            let step = if spins(*t0) { wg::spinner::step_at(t0.elapsed().as_millis()) } else { 0 };
            wg::spinner::draw(rt, brush, &self.gfx, (w - tw) / 2.0 - 14.0 * s, y + th / 2.0, 6.5 * s, step, &self.pal, s);
        }
        let (label, look) = upd.button();
        self.button(rt, brush, Hit::Btn(0), l.btn, label, look, hits);
        line(&self.f.info, LEGAL, 16.0 * s, l.legal, &self.pal.text2);
    }

    /// The spinner's next step, while it turns.
    pub(super) fn arm_spin(&self) {
        if let Body::Aroot { upd: Upd::Checking(t0) } = &self.body {
            if spins(*t0) {
                unsafe {
                    SetTimer(Some(self.fg), TIMER_SPIN, wg::spinner::STEP_MS as u32, None);
                }
            }
        }
    }
}

/// A spinner started at `t0` still turns (never with Reduce Motion; see `spinner::MAX_SECS`).
fn spins(t0: Instant) -> bool {
    !crate::ui::appearance::reduce_motion() && t0.elapsed().as_secs_f32() < wg::spinner::MAX_SECS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system::update::Version;

    #[test]
    fn the_button_follows_the_state() {
        let new = Upd::Done(Outcome::Available(Version::parse("99.0.0").unwrap()));
        assert!(matches!(Upd::Idle.click(), Out::CheckUpdates));
        assert!(matches!(Upd::Checking(Instant::now()).click(), Out::None));
        assert!(matches!(Upd::Done(Outcome::UpToDate).click(), Out::CheckUpdates));
        assert!(matches!(Upd::Done(Outcome::Failed(Why::Network)).click(), Out::CheckUpdates));
        assert!(matches!(new.click(), Out::ReleasePage));
        assert!(new.prominent() && !Upd::Idle.prominent());
        assert!(new.text().starts_with("Aroot 99.0.0 is available."));
    }
}
