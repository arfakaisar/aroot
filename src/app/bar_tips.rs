//! Tooltips on the menu bar's status items and tray icons: after a moment of rest, one timer, no
//! polling. Away with a click, an open menu or panel, the pointer leaving, and in game mode. The
//! logo and the menu titles have none (macOS).

use super::bar_reveal::at_bar;
use super::*;
use crate::system::netlink::Glyph;
use crate::ui::bar::Power;
use crate::ui::tip::Tip;

pub(super) const ROLE_BAR_TIP: isize = 281;
/// The pointer rests on an item.
pub(super) const TIMER_BAR_TIP: usize = 282;
const REST_MS: u32 = 600;

#[derive(Default)]
pub(super) struct BarTips {
    /// Its window, made the first time.
    tip: Option<Tip>,
    /// The item the pointer is on (bar, item).
    on: Option<(usize, Seg)>,
}

impl BarTips {
    pub(super) fn owns(&self, h: HWND) -> bool {
        self.tip.as_ref().is_some_and(|t| t.hwnd == h)
    }
}

// ---------------------------------------------------------------- texts (pure)

fn battery_text(p: u8, power: Power, saver: bool) -> String {
    let how = match (power, saver) {
        (Power::Charging, true) => ", charging, battery saver is on",
        (Power::Charging, false) => ", charging",
        (_, true) => ", battery saver is on",
        (Power::Plugged, false) => ", on the power adapter",
        (Power::Battery, false) => "",
    };
    format!("Battery: {p}%{how}")
}

fn network_text(g: Glyph, speed: &str) -> String {
    match g {
        Glyph::Wired(true) if !speed.is_empty() => format!("Ethernet: connected, {speed}"),
        Glyph::Wired(true) => "Ethernet: connected".into(),
        Glyph::Wired(false) => "Ethernet: no internet".into(),
        Glyph::WifiAlert => "Wi-Fi: no internet".into(),
        Glyph::Wifi(0) => "Wi-Fi: not connected".into(),
        Glyph::Wifi(1) => "Wi-Fi: weak signal".into(),
        Glyph::Wifi(2) => "Wi-Fi: fair signal".into(),
        Glyph::Wifi(_) => "Wi-Fi: strong signal".into(),
    }
}

/// What is in use (camera, microphone, location).
fn privacy_text((camera, mic, location): (bool, bool, bool)) -> Option<String> {
    Some(
        match (camera, mic, location) {
            (true, true, true) => "Camera, microphone and location are in use",
            (true, true, false) => "Camera and microphone are in use",
            (true, false, true) => "Camera and location are in use",
            (false, true, true) => "Microphone and location are in use",
            (true, false, false) => "Camera is in use",
            (false, true, false) => "Microphone is in use",
            (false, false, true) => "Location is in use",
            (false, false, false) => return None,
        }
        .into(),
    )
}

fn today_text() -> String {
    use crate::system::locale;
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{}, {} {} {}", locale::day((t.wDayOfWeek as usize + 6) % 7), t.wDay, locale::month(t.wMonth as u32), t.wYear)
}

impl App {
    /// What the tip of `seg` on this bar says; None = it has none.
    fn tip_text(&self, seg: Seg) -> Option<String> {
        let b = self.bar.as_ref()?;
        match seg {
            Seg::Battery => b.battery.map(|(p, power)| battery_text(p, power, b.saver)),
            Seg::Wifi => Some(network_text(b.glyph, self.link.as_ref().map_or("", |l| l.speed.as_str()))),
            Seg::Search => Some("Spotlight".into()),
            Seg::Control => Some("Control Center".into()),
            Seg::Focus => Some("Focus is on".into()),
            Seg::Input => {
                let code = b.input.as_ref()?;
                let l = crate::system::inputlang::layouts().into_iter().find(|l| l.code == *code)?;
                Some(if l.keyboard.is_empty() { format!("Input: {}", l.language) } else { format!("Input: {}, {}", l.language, l.keyboard) })
            }
            Seg::Privacy => privacy_text(b.in_use),
            Seg::Live => self.live_tip(),
            Seg::Clock => Some(today_text()),
            // Only what didn't fit in the bar.
            Seg::Extra(i) => b.extras.get(i as usize)?.full.clone(),
            Seg::TrayMore if b.tray_open => Some("Hide icons".into()),
            Seg::TrayMore if b.has_hidden_tray() => Some("Show hidden icons".into()),
            Seg::TrayMore => Some("Choose icons".into()),
            Seg::Tray(_) | Seg::TrayHidden(_) => {
                let id = b.tray_id(seg)?;
                let ic = crate::system::tray::icons().into_iter().find(|ic| ic.id == id)?;
                Some(if ic.tip.trim().is_empty() { ic.name() } else { ic.tip.clone() })
            }
            Seg::Logo | Seg::App | Seg::Menu(_) => None,
        }
    }

    /// The pointer moved on this bar (inside `with_bar`).
    pub(super) fn tip_hover(&mut self, seg: Option<Seg>) {
        let on = seg.filter(|s| !matches!(s, Seg::Logo | Seg::App | Seg::Menu(_))).map(|s| (self.bar_at.unwrap_or(0), s));
        if on == self.tips.on {
            return;
        }
        self.hide_tip();
        self.tips.on = on;
        if on.is_some() && !self.menu.is_open() && !self.panel.open {
            self.one_shot(TIMER_BAR_TIP, REST_MS);
        }
    }

    /// A click, or a menu opened: no tip for this item until the pointer comes back to it.
    pub(super) fn tip_clicked(&mut self) {
        self.kill(TIMER_BAR_TIP);
        if let Some(t) = &mut self.tips.tip {
            t.hide();
        }
    }

    /// The pointer left the item, or the bar goes away.
    pub(super) fn hide_tip(&mut self) {
        if self.tips.on.take().is_some() {
            self.tip_clicked();
        }
    }

    pub(super) fn on_tip_timer(&mut self) {
        self.kill(TIMER_BAR_TIP);
        let Some((k, seg)) = self.tips.on else { return };
        if self.game_mode || self.ui_hidden || self.menu.is_open() || self.panel.open || self.bar_drag.is_some() || crate::ui::spotlight::is_open() {
            return;
        }
        self.with_bar(k, |a| {
            // Still there (the bar may have gone, or its items moved).
            let Some(b) = a.bar.as_ref().filter(|b| at_bar(b).and_then(|x| b.seg_at(x)) == Some(seg)) else { return };
            let (cx, under) = ((b.seg_screen_x(seg) + b.seg_screen_right(seg)) / 2, b.y + b.h);
            let Some(text) = a.tip_text(seg) else { return };
            if a.tips.tip.is_none() {
                a.tips.tip = unsafe { create(WS_EX_LAYERED | WS_EX_TRANSPARENT, None, ROLE_BAR_TIP, false) }.and_then(|h| Tip::new(&a.gfx, h)).ok();
            }
            if let Some(t) = &mut a.tips.tip {
                t.show(&a.gfx, &a.pal, &text, (cx, under), &a.mon, a.scale);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_texts() {
        assert_eq!(battery_text(76, Power::Battery, false), "Battery: 76%");
        assert_eq!(battery_text(76, Power::Battery, true), "Battery: 76%, battery saver is on");
        assert_eq!(battery_text(45, Power::Charging, false), "Battery: 45%, charging");
        assert_eq!(battery_text(45, Power::Plugged, true), "Battery: 45%, battery saver is on");
        assert_eq!(network_text(Glyph::Wired(true), "1 Gbps"), "Ethernet: connected, 1 Gbps");
        assert_eq!(network_text(Glyph::Wifi(0), "1 Gbps"), "Wi-Fi: not connected");
        assert_eq!(privacy_text((false, false, false)), None);
        assert_eq!(privacy_text((true, true, false)).as_deref(), Some("Camera and microphone are in use"));
    }
}
