//! Control Center › Sound: the volume, the outputs, one mute for the microphones, and the volume
//! of each app (`system::mixer`). Games are named but left alone.

use super::scroll::List;
use super::*;
use crate::system::mixer::{self, AppVol, Mic, News, Rules};
use crate::ui::icons::Pixels;
use crate::ui::notify::Icon;
use std::sync::Arc;

/// Element ids 3100..3300 belong to this file.
pub(super) const A_MIC: u32 = 3100;
const A_VOLUME_MIXER: u32 = 3101;
/// + slot (`Mix::slots`): an app's slider.
const A_APP: u32 = 3110;
const A_END: u32 = 3300;

const G_APP: char = '\u{ECAA}';

/// Height of an app's row (DIP).
const APP_ROW: f32 = 48.0;
/// Size its icon is loaded at (px): sharp up to 200 %.
const ICON_PX: i32 = 64;

pub(super) fn owns(id: u32) -> bool {
    (A_MIC..A_END).contains(&id)
}

/// Apps' volumes and the microphone, as the Sound view and the microphone module show them.
#[derive(Default)]
pub(super) struct Mix {
    rules: Rules,
    /// The Sound view is open: the apps are followed.
    watching: bool,
    loaded: bool,
    apps: Vec<AppVol>,
    /// Games with sound, as people call them.
    games: Vec<String>,
    /// Which app an id stands for, for as long as the view is open (apps come and go while a
    /// slider is held).
    slots: Vec<String>,
    /// Icons by where they come from; None = asked for, or there is none.
    icons: Vec<(String, Option<Arc<Pixels>>)>,
    mic_on: bool,
    /// None = not read yet, Some(None) = there is no microphone.
    mic: Option<Option<Mic>>,
    mic_want: Option<bool>,
    mic_failed: bool,
}

impl Mix {
    pub fn mic_pending(&self) -> bool {
        self.mic_want.is_some()
    }
}

/// How the apps are listed: by name, Windows' own sounds last.
fn sorted(mut v: Vec<AppVol>) -> Vec<AppVol> {
    v.sort_by_cached_key(|a| (a.key.is_empty(), a.name.to_lowercase(), a.key.clone()));
    v
}

/// The line about the games that make a sound.
fn games_note(games: &[String], all: bool) -> Option<String> {
    match (games.is_empty(), all) {
        (_, true) => Some("The list of games can’t be read: no app is shown".into()),
        (true, _) => None,
        _ => Some(format!("Not changed from here: {}", games.join(", "))),
    }
}

impl Panel {
    /// Which programs are games (before the Control Center opens).
    pub fn set_mix_rules(&mut self, rules: Rules) {
        self.mix.rules = rules;
    }

    pub(super) fn cc_sound(&mut self) -> (f32, f32) {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let mut y = self.cc_header("Sound", None);
        let muted = self.vol.map(|v| v.1).unwrap_or(false);
        self.els.push(El::Slider { r: rf(p, y + 4.0 * s, wr, y + 28.0 * s), v: self.vol.map(|v| v.0), ch: if muted { G_MUTE } else { G_VOL }, id: A_VOL, dim: muted });
        y += 38.0 * s;
        if self.outputs_loaded {
            y = self.cc_label(y, "Output");
            if self.outputs.is_empty() {
                y = self.cc_note(y, "No output devices");
            }
            let outs: Vec<AudioOut> = self.outputs.iter().take(16).cloned().collect();
            let (top, n) = (y, outs.len());
            let slot = self.list_begin(List::Outs);
            for o in outs {
                let id = A_OUT + self.out_rows.len() as u32;
                self.out_rows.push(o.id.clone());
                let pending = self.out_pending.as_deref() == Some(o.id.as_str());
                let failed = self.out_failed.as_deref() == Some(o.id.as_str());
                // macOS marks the output in use by its accent circle alone (no tick).
                let on = (o.default && self.out_pending.is_none()) || pending;
                y = self.cc_row(y, id, cc::out_glyph(o.kind), on, pending, &o.name, failed.then_some("Couldn’t switch"), None);
            }
            y = self.list_end(slot, CC_W, top, y, n, CC_ROW * s);
            y += 4.0 * s;
        }
        // (No microphone: nothing to say about it.)
        if matches!(self.mix.mic, Some(Some(_))) {
            let (muted, sub, _) = self.mic_state();
            y = self.cc_label(y, "Input");
            y = self.cc_row(y, A_MIC, modules::G_MIC_OFF, muted, self.mix.mic_pending(), "Mute Microphone", Some(&sub), None) + 4.0 * s;
        }
        if self.mix.loaded {
            y = self.sound_apps(y);
        }
        let y = y + 4.0 * s;
        self.els.push(El::Sep(p, wr, y));
        let y = self.row(y + 6.0 * s, CC_W, G_EQ, "Volume Mixer…", A_VOLUME_MIXER);
        (CC_W, self.row(y, CC_W, G_GEAR, "Sound Settings…", A_SOUND_SETTINGS) + 8.0 * s)
    }

    fn sound_apps(&mut self, mut y: f32) -> f32 {
        let s = self.s;
        let note = games_note(&self.mix.games, self.mix.rules.all);
        if self.mix.apps.is_empty() && note.is_none() {
            return y;
        }
        y = self.cc_label(y, "Apps");
        let apps = self.mix.apps.clone();
        let (top, n) = (y, apps.len());
        let slot = self.list_begin(List::Apps);
        for a in &apps {
            y = self.app_row(y, a);
        }
        y = self.list_end(slot, CC_W, top, y, n, APP_ROW * s);
        if let Some(t) = note {
            y = self.cc_note(y + 2.0 * s, &t);
        }
        y
    }

    /// An app: its icon, its name, and its slider (whose speaker mutes it).
    fn app_row(&mut self, y: f32, a: &AppVol) -> f32 {
        let s = self.s;
        let (p, wr) = (14.0 * s, CC_W * s - 14.0 * s);
        let h = APP_ROW * s;
        let d = 28.0 * s;
        let icon = match self.mix.icons.iter().find(|i| i.0 == a.icon).and_then(|i| i.1.clone()) {
            Some(px) => Icon::Image(px),
            // (The colours of Aroot's own tiles: a bell for Windows, a window for the rest.)
            None if a.key.is_empty() => Icon::Glyph(G_BELL, (0.56, 0.56, 0.58)),
            None => Icon::Glyph(G_APP, (0.35, 0.47, 0.67)),
        };
        self.els.push(El::Icon { r: rf(p, y + (h - d) / 2.0, p + d, y + (h + d) / 2.0), icon });
        let tx = p + d + 10.0 * s;
        self.text(rf(tx, y + 4.0 * s, wr, y + 20.0 * s), a.name.as_str(), Font::Small, false, Align::Left);
        let id = self.app_id(&a.key);
        self.els.push(El::Slider { r: rf(tx, y + 22.0 * s, wr, y + 43.0 * s), v: Some(a.vol), ch: if a.muted { G_MUTE } else { G_VOL }, id, dim: a.muted });
        y + h
    }

    fn app_id(&mut self, key: &str) -> u32 {
        let slot = self.mix.slots.iter().position(|k| k == key).unwrap_or_else(|| {
            self.mix.slots.push(key.to_string());
            self.mix.slots.len() - 1
        });
        let id = A_APP + slot as u32;
        // (More apps than ids while the view is open: the last ones only show their level.)
        if id < A_END {
            id
        } else {
            0
        }
    }

    fn app_of(&self, id: u32) -> Option<&AppVol> {
        let key = self.mix.slots.get(id.checked_sub(A_APP)? as usize)?;
        self.mix.apps.iter().find(|a| a.key == *key)
    }

    /// Is `id` a volume slider (its speaker mutes)?
    pub(super) fn is_volume(&self, id: u32) -> bool {
        id == A_VOL || (A_APP..A_END).contains(&id)
    }

    /// An app's slider was moved to `v`. false = not an app's.
    pub(super) fn app_volume(&mut self, id: u32, v: f32) -> bool {
        let Some(key) = self.app_of(id).map(|a| a.key.clone()) else { return (A_APP..A_END).contains(&id) };
        for a in self.mix.apps.iter_mut().filter(|a| a.key == key) {
            a.vol = v;
            a.muted &= v <= 0.001;
        }
        if !self.offscreen {
            mixer::set_volume(&key, v);
        }
        true
    }

    /// What an app's slider shows: (level, muted).
    pub(super) fn app_level(&self, id: u32) -> Option<(f32, bool)> {
        self.app_of(id).map(|a| (a.vol, a.muted))
    }

    // ------------------------------------------------------------ microphone

    /// The microphones: (all muted, what to say about it, there is one).
    pub(super) fn mic_state(&self) -> (bool, String, bool) {
        match &self.mix.mic {
            None => (false, String::new(), false),
            Some(None) => (false, "No Microphone".into(), false),
            Some(Some(m)) => {
                let muted = self.mix.mic_want.unwrap_or(m.muted());
                let sub = if self.mix.mic_failed {
                    "Couldn’t change the microphone".into()
                } else if self.mix.mic_pending() {
                    String::from(if muted { "Muting…" } else { "Turning On…" })
                } else {
                    m.sub()
                };
                (muted, sub, true)
            }
        }
    }

    /// Follow the microphone while something shows it: the Sound view, or its module.
    pub(super) fn mic_sync(&mut self, open: bool) {
        let on = open && !self.offscreen && (self.view == CcView::Sound || self.grid.has(modules::Module::Mic));
        if std::mem::replace(&mut self.mix.mic_on, on) != on {
            if !on {
                (self.mix.mic, self.mix.mic_want, self.mix.mic_failed) = (None, None, false);
            }
            mixer::watch_mic(on);
        }
    }

    // ------------------------------------------------------------ apps

    /// The Sound view opened or closed: follow the apps' volumes.
    pub(super) fn mix_watch(&mut self, on: bool) {
        if std::mem::replace(&mut self.mix.watching, on) == on {
            return;
        }
        self.mix.loaded = false;
        self.mix.slots.clear();
        self.mix.apps.clear();
        self.mix.games.clear();
        if !on {
            self.mix.icons.clear();
        }
        if !self.offscreen {
            mixer::watch_apps(on.then(|| self.mix.rules.clone()));
        }
    }

    /// Another output is the default now: the apps' volumes on that one.
    pub(super) fn mix_reopen(&mut self) {
        if self.mix.watching && !self.offscreen {
            mixer::watch_apps(Some(self.mix.rules.clone()));
        }
    }

    /// News from the mixer. true = lay out again.
    pub(super) fn mix_news(&mut self, n: News) -> bool {
        if self.kind != Some(PanelKind::Control) {
            return false;
        }
        match n {
            News::Apps(..) if !self.mix.watching => return false,
            News::Apps(mut apps, games) => {
                // Under the pointer the slider is the pointer's.
                if let Some(held) = self.drag.and_then(|id| self.app_of(id)).cloned() {
                    for a in apps.iter_mut().filter(|a| a.key == held.key) {
                        (a.vol, a.muted) = (held.vol, held.muted);
                    }
                }
                for src in apps.iter().map(|a| &a.icon).filter(|i| !i.is_empty()) {
                    if !self.mix.icons.iter().any(|i| i.0 == *src) {
                        self.mix.icons.push((src.clone(), None));
                        mixer::load_icon(src.clone(), ICON_PX);
                    }
                }
                self.mix.loaded = true;
                (self.mix.apps, self.mix.games) = (sorted(apps), games);
            }
            News::Mic(m, failed) => {
                if !self.mix.mic_on {
                    return false;
                }
                // (A report from before our own change doesn't end the wait for it.)
                if failed || m.as_ref().is_none_or(|m| Some(m.muted()) == self.mix.mic_want) {
                    self.mix.mic_want = None;
                }
                self.mix.mic = Some(m);
                self.mix.mic_failed = failed;
            }
            News::Icon(src, px) => {
                let Some(i) = self.mix.icons.iter_mut().find(|i| i.0 == src) else { return false };
                i.1 = px;
            }
        }
        true
    }

    /// A click on one of this file's elements.
    pub(super) fn sound_click(&mut self, g: &Gfx, pal: &Palette, id: u32) -> Option<Ext> {
        if id == A_VOLUME_MIXER {
            return Some(Ext::Uri("ms-settings:apps-volume"));
        }
        if id == A_MIC {
            if self.mix.mic_pending() {
                return None;
            }
            // Half muted (one of two): the first click makes it whole.
            let on = !self.mic_state().0;
            self.mix.mic_failed = false;
            self.mix.mic_want = Some(on);
            if !self.offscreen {
                mixer::set_mic_mute(on);
            }
        } else if let Some(key) = self.app_of(id).map(|a| a.key.clone()) {
            for a in self.mix.apps.iter_mut().filter(|a| a.key == key) {
                a.muted = !a.muted;
                if !self.offscreen {
                    mixer::set_mute(key.clone(), a.muted);
                }
            }
        }
        self.relayout(g, pal);
        None
    }

    /// For the off-screen renders: `apps` = (name, level, muted).
    #[cfg(aroot_dev)]
    pub(super) fn mix_sample(&mut self, apps: &[(&str, f32, bool)], games: &[&str], mic: &[(&str, bool)]) {
        self.mix.loaded = true;
        self.mix.apps = sorted(
            apps.iter()
                .map(|(n, vol, muted)| AppVol { key: if *n == "System Sounds" { String::new() } else { n.to_lowercase() }, name: n.to_string(), vol: *vol, muted: *muted, ..Default::default() })
                .collect(),
        );
        self.mix.games = games.iter().map(|g| g.to_string()).collect();
        self.mix.mic = Some((!mic.is_empty()).then(|| Mic { devices: mic.iter().map(|d| (d.0.to_string(), d.1)).collect() }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_sounds_come_last() {
        let a = |key: &str, name: &str| AppVol { key: key.into(), name: name.into(), ..Default::default() };
        let v = sorted(vec![a("", "System Sounds"), a("b.exe", "zoom"), a("a.exe", "Spotify")]);
        assert_eq!(v.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Spotify", "zoom", "System Sounds"]);
    }

    #[test]
    fn games_are_named_not_changed() {
        assert_eq!(games_note(&[], false), None);
        assert!(games_note(&["Valorant".into()], false).unwrap().ends_with("Valorant"));
        assert!(games_note(&[], true).is_some());
    }
}

/// With a real panel, which only developer builds can make off screen.
#[cfg(all(test, aroot_dev))]
mod panel_tests {
    use super::*;

    #[test]
    fn an_apps_slider_stays_its_own() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let mut p = Panel::offscreen(&g, true).unwrap();
        p.sample(true);
        (p.kind, p.view) = (Some(PanelKind::Control), CcView::Sound);
        p.mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        (p.anchor, p.top) = ((1860, 1900), 30);
        p.mix_sample(&[("Discord", 0.5, true), ("Spotify", 0.8, false)], &[], &[("Array", false), ("Headset", true)]);
        p.relayout(&g, &pal);
        let spotify = p.app_id("spotify");
        // Another app starts and sorts in between: the same id is still Spotify's.
        p.mix_sample(&[("Discord", 0.5, true), ("Edge", 1.0, false), ("Spotify", 0.8, false)], &[], &[("Array", false), ("Headset", true)]);
        p.relayout(&g, &pal);
        assert_eq!(p.app_id("spotify"), spotify);
        assert!(p.app_volume(spotify, 0.3));
        assert_eq!(p.app_level(spotify), Some((0.3, false)));
        // Turned up, a muted app is heard again; its speaker mutes it.
        let discord = p.app_id("discord");
        assert!(p.app_volume(discord, 0.6));
        assert_eq!(p.app_level(discord), Some((0.6, false)));
        p.sound_click(&g, &pal, discord);
        assert_eq!(p.app_level(discord), Some((0.6, true)));
        // It quits while it is held: nothing else moves.
        p.mix_sample(&[("Spotify", 0.8, false)], &[], &[]);
        assert!(p.app_volume(discord, 0.1));
        assert_eq!(p.app_level(spotify), Some((0.8, false)));
        assert!(!p.app_volume(A_VOL, 0.1));
        // One microphone of two is muted: the switch isn't on, and a click mutes both.
        p.mix_sample(&[], &[], &[("Array", false), ("Headset", true)]);
        assert!(!p.mic_state().0);
        p.sound_click(&g, &pal, A_MIC);
        assert!(p.mic_state().0 && p.mix.mic_pending());
    }
}
