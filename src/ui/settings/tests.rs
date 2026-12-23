//! System Settings: every switch shows what it changes, the window fits every display, and what
//! has the focus keeps it when a list comes back in another order.

use super::*;
use crate::system::admin::Key;

/// What a click on a switch changes, as the app does it (`App::apply_setting`): in the config, or
/// in the live values read back from Windows. false = no such switch is known here.
fn flip(a: Act, c: &mut Config, l: &mut Live) -> bool {
    let slow = l.slow.as_mut();
    let b = match a {
        Act::Autostart => &mut l.autostart,
        Act::HideTaskbar => &mut c.hide_taskbar,
        Act::Integration(0) => &mut c.takeover,
        Act::Integration(_) => &mut c.notify_takeover,
        Act::LookAccent => &mut c.look_accent,
        Act::LookCursors => &mut c.look_cursors,
        Act::LookWallpaper => &mut c.look_wallpaper,
        Act::WinStyle => &mut c.window_style,
        Act::WinCorners => &mut c.window_corners,
        Act::WinTitlebars => &mut c.window_titlebars,
        Act::TrafficLights => &mut c.traffic_lights,
        Act::TrafficSelfdrawn => &mut c.traffic_lights_selfdrawn,
        Act::TrayHost => &mut c.tray_host,
        Act::TrayMono => &mut c.tray_monochrome,
        Act::TrayBanners => &mut c.tray_banners,
        Act::Previews => &mut c.window_previews,
        Act::GlassPour => &mut c.glass_pour,
        Act::GlassPrism => &mut c.glass_prism,
        Act::DockBadges => &mut c.dock_badges,
        Act::DesktopIcons => &mut c.desktop_icons,
        Act::Widgets => &mut c.widgets,
        Act::MenuBar => &mut c.menubar,
        Act::BarGlass => &mut c.menubar_glass,
        Act::BarMatch => &mut c.menubar_match,
        Act::BatteryPct => &mut c.battery_percent,
        Act::LiveCapsule => &mut c.live_capsule,
        Act::LiveMusic => &mut c.live_music,
        Act::GameOtherDisplay => &mut c.game_other_display,
        Act::GameStats => &mut c.game_stats,
        Act::Animations => &mut l.input.animations,
        Act::MagOn => {
            c.magnification = if c.magnification > 1.01 { 1.0 } else { 1.75 };
            return true;
        }
        Act::Mission => {
            let on = crate::ui::mission::hotkey_label(&c.mission_hotkey).is_some();
            c.mission_hotkey = if on { "off".into() } else { crate::ui::mission::DEFAULT_HOTKEY.into() };
            return true;
        }
        Act::WifiPower => return l.wifi.as_mut().map(|w| w.radio_on = !w.radio_on).is_some(),
        Act::BtPower => {
            l.bt = l.bt.map(|b| b.map(|on| !on));
            return true;
        }
        Act::Hotspot => return l.hotspot.as_mut().map(|h| h.on = !h.on).is_some(),
        Act::NightShift => return l.night.as_mut().map(|n| n.on = !n.on).is_some(),
        Act::Hdr => return l.displays.as_mut().and_then(|d| d.hdr.as_mut()).map(|h| h.on = !h.on).is_some(),
        Act::Mute => return l.volume.as_mut().map(|v| v.1 = !v.1).is_some(),
        Act::AppTitle(i) => return l.apptitle.get_mut(i as usize).map(|a| a.on = !a.on).is_some(),
        Act::Tune(i) => {
            use crate::system::tune::State;
            return slow.and_then(|s| s.tune.get_mut(i as usize)).map(|t| t.state = if t.state == State::On { State::Off } else { State::On }).is_some();
        }
        Act::LoginItem(i) => return slow.and_then(|s| s.login.get_mut(i)).map(|x| x.on = !x.on).is_some(),
        Act::Admin(k, v) => {
            let Some(s) = slow else { return false };
            match k {
                Key::TimeAuto => s.time_auto = Some(v),
                Key::TzAuto => s.tz_auto = Some(v),
                Key::NaturalScroll => s.natural = Some(v),
                Key::Privacy(d) => return s.access.iter_mut().find(|a| a.0 == d).map(|a| a.1 = v).is_some(),
                _ => return false,
            }
            return true;
        }
        _ => return false,
    };
    *b = !*b;
    true
}

fn state() -> (Config, Live) {
    let mut l = Live::sample();
    // Nothing is running that greys the padlock rows out.
    l.admin_busy = None;
    (Config::default(), l)
}

/// The switches of a pane: (row title, what it does, on, enabled).
fn switches(p: Pane, c: &Config, l: &Live) -> Vec<(String, Act, bool, bool)> {
    let page = panes::build(p, &panes::Ctx { cfg: c, live: l, pw_for: None, dns_for: None });
    let mut v = Vec::new();
    for b in page.blocks {
        if let Block::Group { rows, .. } = b {
            for r in rows {
                if let Ctl::Switch(on, en) = r.ctl {
                    v.push((r.title, r.act, on, en));
                }
            }
        }
    }
    v
}

#[test]
fn every_switch_moves_when_its_setting_changes() {
    let mut seen = 0;
    for p in catalog::ALL.iter().copied() {
        let (c, l) = state();
        for (title, act, on, _) in switches(p, &c, &l).into_iter().filter(|s| s.3) {
            let (mut c, mut l) = state();
            assert!(flip(act, &mut c, &mut l), "{p:?} > {title}: {act:?} is not in the table of this test");
            let now = switches(p, &c, &l);
            let s = now.iter().find(|s| s.0 == title && s.1.same(act)).unwrap_or_else(|| panic!("{p:?} > {title} is gone after a click"));
            assert_eq!(s.2, !on, "{p:?} > {title} shows what it was");
            seen += 1;
        }
    }
    // (The sample state has every pane's switches.)
    assert!(seen > 30, "{seen}");
}

#[test]
fn the_notification_switch_waits_and_says_why_it_failed() {
    let (c, mut l) = state();
    let row = |c: &Config, l: &Live| {
        let page = panes::build(Pane::General, &panes::Ctx { cfg: c, live: l, pw_for: None, dns_for: None });
        page.blocks
            .into_iter()
            .find_map(|b| match b {
                Block::Group { rows, .. } => rows.into_iter().find(|r| r.act == Act::Integration(1)),
                _ => None,
            })
            .expect("the row")
    };
    let idle = row(&c, &l);
    assert_eq!(idle.ctl, Ctl::Switch(false, true));
    l.notify_busy = true;
    assert!(matches!(row(&c, &l).ctl, Ctl::Busy(_)), "no switch to click twice");
    l.notify_busy = false;
    l.notify_error = Some("notification access not granted (denied)".into());
    let failed = row(&c, &l);
    assert_eq!(failed.ctl, Ctl::Switch(false, true));
    assert_ne!(failed.note, idle.note);
}

#[test]
fn height_fits_the_display_it_is_on() {
    // The default on a large display, less on a small one, never under the lowest.
    assert_eq!(fit_h(WIN_H, 1440.0, 1.0), 640.0);
    assert_eq!(fit_h(WIN_H, 720.0, 1.0), 600.0);
    assert_eq!(fit_h(WIN_H, 1080.0, 2.0), 840.0);
    assert_eq!(fit_h(WIN_H, 400.0, 1.0), 360.0);
    // A height dragged by the user and kept as DIP comes back to the same pixels at any scale.
    for s in [1.0, 1.25, 1.5, 1.75, 2.0, 2.25] {
        for px in 900..940 {
            let px = px as f32;
            assert_eq!(fit_h(px / s, 4000.0, s), px, "{px} at {s}");
        }
    }
}

#[test]
fn the_pointer_stays_on_the_title_bar() {
    let at = RECT { left: 1000, top: 40, right: 2000, bottom: 900 };
    // The suggested size: the suggested place.
    assert_eq!(place_in(&at, 1000, Some(POINT { x: 1900, y: 50 })), (1000, 40));
    assert_eq!(place_in(&at, 800, None), (1000, 40));
    // Narrower: a pointer near the right end is still over it, at the same part.
    let (x, y) = place_in(&at, 800, Some(POINT { x: 1900, y: 50 }));
    assert_eq!((x, y), (1900 - 720, 40));
    assert!(x <= 1900 && 1900 < x + 800);
    // A pointer that isn't over the suggested rect doesn't move it.
    assert_eq!(place_in(&at, 800, Some(POINT { x: 10, y: 50 })), (1000, 40));
}

#[test]
fn only_top_and_bottom_resize() {
    for (hit, want) in [(HTLEFT, HTBORDER), (HTRIGHT, HTBORDER), (HTTOPLEFT, HTTOP), (HTTOPRIGHT, HTTOP), (HTBOTTOMLEFT, HTBOTTOM), (HTBOTTOMRIGHT, HTBOTTOM), (HTTOP, HTTOP), (HTCAPTION, HTCAPTION), (HTCLIENT, HTCLIENT), (HTCLOSE, HTCLOSE)] {
        assert_eq!(Settings::hit_frame(hit), want);
    }
}

fn id(i: usize, act: Act, title: &str, chip: &str) -> Id {
    Id { i, act, title: title.into(), chip: chip.into() }
}

#[test]
fn focus_follows_its_control_through_a_new_order() {
    let nets = |names: &[&str]| -> Vec<Id> {
        let mut v = vec![id(0, Act::WifiPower, "Wi‑Fi", "")];
        v.extend(names.iter().enumerate().map(|(k, n)| id(k + 1, Act::WifiJoin(k), n, "")));
        v
    };
    let was = nets(&["Studio", "Guest", "Cafe"]);
    let now = nets(&["Cafe", "Studio", "Guest"]);
    // "Guest" moved down with its place in the list.
    assert_eq!(find_again(&was[2], &now), Some(3));
    assert_eq!(find_again(&was[0], &now), Some(0));
    // Out of range now: nothing has the focus, not another network.
    assert_eq!(find_again(&was[2], &nets(&["Cafe", "Studio"])), None);
    // Two networks with one name: the one at the old place.
    assert_eq!(find_again(&nets(&["Guest", "Guest"])[2], &nets(&["Guest", "Guest"])), Some(2));
    // Chips are told apart by what is on them.
    let games = |names: &[&str]| -> Vec<Id> { names.iter().enumerate().map(|(k, n)| id(k, Act::RemoveGame(k), "", n)).collect() };
    assert_eq!(find_again(&games(&["a.exe", "b.exe"])[1], &games(&["b.exe", "c.exe"])), Some(0));
    // A row whose title changed is still the same control, a value doesn't matter.
    assert_eq!(find_again(&id(4, Act::Reveal(0.0), "Reveal delay", ""), &[id(5, Act::Reveal(200.0), "Delay", "")]), Some(5));
    // Rows that open pages are told apart by the page.
    let go = [id(0, Act::Go(Pane::About), "About", ""), id(1, Act::Go(Pane::Storage), "Storage", "")];
    assert_eq!(find_again(&go[1], &go[..1]), None);
}

#[test]
fn back_skips_the_pane_that_is_open() {
    let mut h = vec![Pane::Sound, Pane::General, Pane::General];
    // (A search led back to General.)
    assert_eq!(step_from(Pane::General, &mut h), Some(Pane::Sound));
    assert!(h.is_empty());
    assert_eq!(step_from(Pane::General, &mut vec![Pane::General]), None);
}

#[test]
fn fields_take_only_what_belongs_in_them() {
    let add = |e, had: &str, t: &str| {
        let mut s = had.to_string();
        add_text(&mut s, t, e);
        s
    };
    assert_eq!(add(Entry::Password, "", "pass word\r\n"), "pass word");
    assert_eq!(add(Entry::Password, &"a".repeat(60), "bcdefgh").len(), 64);
    assert_eq!(add(Entry::Servers, "", "1.1.1.1\n2606:4700::1111 (dns)"), "1.1.1.1 2606:4700::1111 d");
    assert_eq!(add(Entry::Search, "", "wi\tfi"), "wifi");
}

/// The window itself, never shown.
struct Hidden {
    g: Gfx,
    cfg: Config,
    st: Settings,
}

const MON: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };

impl Hidden {
    fn new(p: Pane) -> Hidden {
        let g = Gfx::new().unwrap();
        let hwnd = unsafe { CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), w!("aroot settings test"), WS_POPUP, 0, 0, 1, 1, None, None, None, None) }.unwrap();
        let mut st = Settings::build(&g, hwnd, p, 1.0).unwrap();
        st.live = Live::sample();
        let mut h = Hidden { g, cfg: Config::default(), st };
        h.lay();
        h
    }

    fn lay(&mut self) {
        self.st.refresh(&self.g, &self.cfg, MON, false);
    }

    fn widget(&self, act: Act) -> usize {
        self.st.widgets.iter().position(|w| w.act.same(act)).expect("the control")
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        self.st.close();
    }
}

#[test]
fn the_keyboard_comes_back_when_the_field_goes() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_RETURN, VK_TAB};
    let mut h = Hidden::new(Pane::Wifi);
    let ssid = h.st.live.wifi.as_ref().unwrap().nets.iter().find(|n| !n.connected).unwrap().ssid.clone();
    h.st.pw_for = Some(ssid);
    h.st.set_field(String::new());
    h.lay();
    for c in "secret".encode_utf16() {
        h.st.on_char(c);
    }
    assert!(h.st.field_focus && h.st.password == "secret");
    // Tab goes on from the field, and comes back to it.
    h.st.on_key(VK_TAB.0, false, false, false);
    assert!(!h.st.field_focus && h.st.password == "secret");
    h.st.on_key(VK_TAB.0, false, true, false);
    assert!(h.st.field_focus);
    // Return: the app takes the password, and the row goes with the next layout.
    assert!(matches!(h.st.on_key(VK_RETURN.0, false, false, false), Outcome::Set(Act::WifiPassword, true)));
    let _ = h.st.take_password();
    h.st.pw_for = None;
    h.lay();
    assert!(!h.st.field_focus);
    h.st.on_char(b's' as u16);
    assert!(h.st.search == "s" && h.st.password.is_empty());

    // The network is out of reach while its password is typed.
    let mut h = Hidden::new(Pane::Wifi);
    h.st.pw_for = h.st.live.wifi.as_ref().unwrap().nets.iter().find(|n| !n.connected).map(|n| n.ssid.clone());
    h.st.set_field("half a pass".into());
    h.lay();
    assert!(h.st.field_focus);
    h.st.live.wifi.as_mut().unwrap().nets.retain(|n| n.connected);
    h.lay();
    assert!(!h.st.field_focus && h.st.pw_for.is_none() && h.st.password.is_empty());
}

#[test]
fn an_arrow_key_moves_the_repeat_delay_by_one() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LEFT, VK_RIGHT};
    let mut h = Hidden::new(Pane::Keyboard);
    for (from, vk, to) in [(3, VK_RIGHT, 2), (2, VK_RIGHT, 1), (1, VK_RIGHT, 0), (0, VK_LEFT, 1), (2, VK_LEFT, 3)] {
        h.st.live.input.key_delay = from;
        h.lay();
        h.st.focus = Some(h.widget(Act::KeyDelay(0.0)));
        let Outcome::Set(Act::KeyDelay(v), true) = h.st.on_key(vk.0, false, false, false) else { panic!("nothing from {from}") };
        // (As the app rounds it.)
        assert_eq!(((1.0 - v) * 3.0).round() as u32, to, "from {from}");
    }
}

#[test]
fn leaving_a_pane_in_the_middle_of_a_drag_does_both() {
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_TAB;
    let mut h = Hidden::new(Pane::Keyboard);
    let i = h.widget(Act::KeyDelay(0.0));
    (h.st.drag, h.st.drag_x) = (Some(i), h.st.widgets[i].r.right);
    assert!(matches!(h.st.on_key(VK_TAB.0, true, false, false), Outcome::Pane(Pane::Keyboard)));
    assert_ne!(h.st.pane, Pane::Keyboard);
    h.lay();
    assert!(matches!(h.st.take_dropped(), Some(Act::KeyDelay(v)) if v > 0.99));
}
