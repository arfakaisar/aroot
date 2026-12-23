//! Off-screen renders of the panels (`--cc-render`, and the sample state `--wifi-render` uses): no windows, no workers, no settings changed.

use super::*;

impl Panel {
    /// A panel that never shows a window (`--cc-render`): renders into its surface only.
    pub fn offscreen(g: &Gfx, dark: bool) -> Result<Panel> {
        let mut p = Self::with_host(g, GlassHost::new(None, HWND::default(), dark), HWND::default())?;
        p.offscreen = true;
        Ok(p)
    }
}

/// The Control Center as it stands on the screen: its pieces of live glass over the picture `bg`
/// (BGRA, opaque) and the content on top (`--liquid-render`).
pub fn render_cc_over(g: &Gfx, bg: &[u8], (w, h): (u32, u32), dark: bool, s: f32, path: &std::path::Path) -> Result<()> {
    let mut p = Panel::offscreen(g, dark)?;
    p.sample(dark);
    p.kind = Some(PanelKind::Control);
    p.view = CcView::Main;
    p.mon = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
    p.set_scale(s);
    p.anchor = (w as i32 - 24, w as i32 - 24);
    p.top = (38.0 * s) as i32;
    p.relayout(g, &Palette::new(dark, crate::ui::backdrop::tint(), crate::config::Accent::Blue));
    let (sx, sy) = (p.sx, p.sy);
    let still = |(x, y, tw, th, radius): (i32, i32, i32, i32, f32)| crate::ui::liquid::StillGlass { rect: (sx + x, sy + y, tw, th), radius, look: crate::ui::backdrop::Look::Tile, dark: true, opacity: 1.0, scale: s };
    let glasses: Vec<_> = p.tiles().into_iter().map(still).collect();
    let base = crate::ui::liquid::render_still(bg, w, h, &glasses, false)?;
    let mut out: Vec<u32> = base.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes([c[0], c[1], c[2], 255])).collect();
    let top = p.surf.pixels();
    for (k, px) in top.iter().enumerate() {
        let (x, y) = (sx + k as i32 % p.surf.w, sy + k as i32 / p.surf.w);
        if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || px >> 24 == 0 {
            continue;
        }
        let o = &mut out[(y as u32 * w + x as u32) as usize];
        let (a, b) = (px.to_le_bytes(), o.to_le_bytes());
        let mix = |i: usize| (a[i] as u32 + b[i] as u32 * (255 - a[3] as u32) / 255).min(255) as u8;
        *o = u32::from_le_bytes([mix(0), mix(1), mix(2), 255]);
    }
    crate::ui::gfx::write_png(path, w, h, &out, false)
}

/// `aroot --cc-render <dir>`: render the Control Center (the module grid and every detail
/// view, light and dark, with sample data and with what this PC really has) to PNGs, without
/// creating a window, touching the taskbar or changing any setting. Returns a text report
/// (including the read-only device probe).
pub fn render_cc_shots(dir: &std::path::Path) -> String {
    let mut log = String::new();
    if let Err(e) = std::fs::create_dir_all(dir) {
        return format!("cannot create {}: {e}\n", dir.display());
    }
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return format!("Direct2D failed: {e}\n"),
    };
    let probe = devices::probe();
    log.push_str("---- probe (read-only)\n");
    log.push_str(&probe.log);
    // Nearby devices need a Bluetooth inquiry (10 s, nothing is paired or connected): only on
    // request, since an inquiry can make Bluetooth audio stutter for a moment.
    let near = if std::env::var("AROOT_BT_SCAN").is_ok_and(|v| v == "1") {
        let (list, l) = btpair::probe(10_000);
        log.push_str(&l);
        list
    } else {
        None
    };
    log.push_str("---- renders\n");
    let views = [
        (CcView::Main, "main"),
        (CcView::Wifi, "wifi"),
        (CcView::Bluetooth, "bluetooth"),
        (CcView::Hotspot, "hotspot"),
        (CcView::Focus, "focus"),
        (CcView::Display, "display"),
        (CcView::Sound, "sound"),
        (CcView::Mirror, "mirror"),
    ];
    log.push_str("---- display probe (read-only)\n");
    log.push_str(&display::probe());
    for dark in [false, true] {
        let pal = Palette::new(dark, 0.5, crate::config::Accent::Blue);
        let theme = if dark { "dark" } else { "light" };
        for (v, name) in views {
            let Ok(mut p) = Panel::offscreen(&g, dark) else { continue };
            p.sample(dark);
            p.shot(&g, &pal, v, 1.5, &dir.join(format!("cc-{name}-{theme}.png")), &mut log);
        }
        // The Battery menu (the bar's battery item): on battery, plugged in not charging, and with
        // Battery Saver on.
        for (k, (ac, charging, saver)) in [(false, false, false), (true, false, false), (false, false, true)].into_iter().enumerate() {
            let Ok(mut p) = Panel::offscreen(&g, dark) else { continue };
            p.batt = Some(crate::system::controls::BatteryInfo { percent: 76, ac, charging, secs_left: (!ac).then_some(4 * 3600 + 12 * 60), saver });
            p.mode = Some(Some(1));
            p.shot_kind(&g, &pal, PanelKind::Battery, 1.5, &dir.join(format!("battery-{k}-{theme}.png")), &mut log);
        }
        // The Calendar (the clock): this month with sample dates.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            let today = crate::features::today::today_number();
            let ev = |d: i64, what: &str| {
                let (_, m, dd) = crate::features::today::civil_from_days(today + d);
                crate::features::CalEvent { day: today + d, label: format!("{dd} {}", &MONTH_NAMES[(m - 1) as usize][..3]), what: what.into(), days: d, approx: false }
            };
            p.set_calendar_events(vec![ev(0, "Team review"), ev(1, "Dentist"), ev(4, "Release 1.1"), ev(8, "Winter break begins")]);
            p.shot_kind(&g, &pal, PanelKind::Calendar, 1.5, &dir.join(format!("calendar-{theme}.png")), &mut log);
            // A date without a link, clicked once: its day in the month.
            let _ = p.cal_event_click(3);
            p.shot_kind(&g, &pal, PanelKind::Calendar, 1.5, &dir.join(format!("calendar-selected-{theme}.png")), &mut log);
            p.set_calendar_events(Vec::new());
            p.shot_kind(&g, &pal, PanelKind::Calendar, 1.5, &dir.join(format!("calendar-unset-{theme}.png")), &mut log);
            p.cal_status = crate::features::today::Status::Unreadable;
            p.shot_kind(&g, &pal, PanelKind::Calendar, 1.5, &dir.join(format!("calendar-failed-{theme}.png")), &mut log);
        }
        // What couldn't be read, with "Try Again"; nothing there; still waiting.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.shot_kind(&g, &pal, PanelKind::Battery, 1.5, &dir.join(format!("battery-none-{theme}.png")), &mut log);
            p.batt_failed = true;
            p.shot_kind(&g, &pal, PanelKind::Battery, 1.5, &dir.join(format!("battery-failed-{theme}.png")), &mut log);
        }
        let on = |f: fn(&mut WifiState)| {
            let mut w = WifiState { present: true, radio_on: true, ..Default::default() };
            f(&mut w);
            w
        };
        let states = [
            ("waiting", false, WifiState::default()),
            ("failed", true, WifiState { failed: true, ..Default::default() }),
            ("none", true, WifiState::default()),
            ("off", true, on(|w| w.radio_on = false)),
            ("list-failed", true, on(|w| w.failed = true)),
            ("denied", true, on(|w| w.denied = true)),
            ("empty", true, on(|_| {})),
            ("searching", true, on(|w| w.scanning = true)),
        ];
        for (name, loaded, st) in states {
            if let Ok(mut p) = Panel::offscreen(&g, dark) {
                (p.wifi, p.wifi_loaded) = (st, loaded);
                p.shot_kind(&g, &pal, PanelKind::Wifi, 1.5, &dir.join(format!("wifi-{name}-{theme}.png")), &mut log);
            }
        }
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.bt_sample(0);
            p.bt_list_ok = Some(false);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bt-list-failed-{theme}.png")), &mut log);
        }
        // Edge states: nothing playing / Bluetooth off / switch failures.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.media = None;
            p.bt = Some(false);
            p.hotspot = Some(Hotspot { supported: false, note: "Connect to the internet to share it".into(), ..Default::default() });
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-idle-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bluetooth-off-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Hotspot, 1.5, &dir.join(format!("cc-hotspot-unavailable-{theme}.png")), &mut log);
        }
        // A radio stream (nothing to skip to), the pointer on its title and then held there; more
        // paired devices than fit.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            if let Some(m) = &mut p.media {
                m.can = crate::system::media::MediaCan { prev: false, play: true, next: false };
            }
            p.hover = Some(playing::A_NP);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-radio-hover-{theme}.png")), &mut log);
            p.pressed = Some(playing::A_NP);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-radio-press-{theme}.png")), &mut log);
            (p.hover, p.pressed) = (None, None);
            p.bt_ops.clear();
            for i in 0..9 {
                p.bt_devs.push(BtDev { id: format!("more{i}"), name: format!("Device {i}"), connected: false, kind: BtKind::Other, audio: false });
            }
            p.bt_sheet = Some(("more4".into(), BtSheet::Forget));
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bluetooth-many-{theme}.png")), &mut log);
        }
        // Now Playing: with its position, held by the pointer, with players to choose from, a live
        // stream without artwork, nothing at all.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            use crate::system::media::{MediaSource, Timeline};
            p.sample(dark);
            let src = |id: usize, app: &str, title: &str, playing: bool, shown: bool| MediaSource { id, app: app.into(), title: title.into(), playing, shown };
            if let Some(m) = &mut p.media {
                m.timeline = Some(Timeline::new(202.0, 73.4, true));
            }
            p.shot(&g, &pal, CcView::Playing, 1.5, &dir.join(format!("cc-playing-{theme}.png")), &mut log);
            (p.drag, p.np.held) = (Some(playing::A_SCRUB), Some(150.0));
            p.shot(&g, &pal, CcView::Playing, 1.5, &dir.join(format!("cc-playing-held-{theme}.png")), &mut log);
            (p.drag, p.np.held) = (None, None);
            if let Some(m) = &mut p.media {
                m.sources = vec![src(1, "Spotify", "Blinding Lights", true, true), src(2, "Edge", "How glass is made", true, false), src(3, "VLC", "Holiday 2025", false, false)];
            }
            p.shot(&g, &pal, CcView::Playing, 1.5, &dir.join(format!("cc-playing-sources-{theme}.png")), &mut log);
            if let Some(m) = &mut p.media {
                (m.art, m.timeline) = (None, None);
                (m.title, m.artist) = ("BBC Radio 6 Music".into(), String::new());
                m.can = crate::system::media::MediaCan { prev: false, play: true, next: false };
                m.sources.clear();
            }
            p.shot(&g, &pal, CcView::Playing, 1.5, &dir.join(format!("cc-playing-live-{theme}.png")), &mut log);
            p.media = None;
            p.shot(&g, &pal, CcView::Playing, 1.5, &dir.join(format!("cc-playing-none-{theme}.png")), &mut log);
        }
        // Sound: apps, a game that is left alone, both microphone states, more apps than fit.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            let apps = [("Spotify", 0.8, false), ("Discord", 0.55, false), ("Microsoft Edge", 1.0, true), ("System Sounds", 0.4, false)];
            p.mix_sample(&apps, &["Silver Palace"], &[("Microphone Array (Realtek(R) Audio)", false)]);
            p.shot(&g, &pal, CcView::Sound, 1.5, &dir.join(format!("cc-sound-apps-{theme}.png")), &mut log);
            let many = [("Spotify", 0.8, false), ("Discord", 0.55, false), ("Microsoft Edge", 1.0, true), ("System Sounds", 0.4, false), ("VLC", 1.0, false), ("Zoom", 0.9, false), ("OBS Studio", 0.7, false)];
            p.mix_sample(&many, &[], &[("Microphone Array", true), ("Headset (WH-1000XM4)", true)]);
            p.shot(&g, &pal, CcView::Sound, 1.5, &dir.join(format!("cc-sound-muted-{theme}.png")), &mut log);
        }
        // Edit Controls and other arrangements: every module small, every module at its other size.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            use modules::Module;
            p.sample(dark);
            p.mix_sample(&[], &[], &[("Microphone Array", true)]);
            p.shot(&g, &pal, CcView::Edit, 1.5, &dir.join(format!("cc-edit-{theme}.png")), &mut log);
            p.grid_sample(&[], Some((Module::Dark, (232.0, 215.0))));
            p.shot(&g, &pal, CcView::Edit, 1.5, &dir.join(format!("cc-edit-drag-{theme}.png")), &mut log);
            p.grid_sample(&["nowplaying:large", "focus:small", "darkmode", "microphone", "nightshift", "sound", "display:wide", "sound:wide", "hdr:wide", "screenshot:wide", "mirroring:wide"], None);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-custom-{theme}.png")), &mut log);
            p.grid_sample(&["nowplaying:large", "connectivity", "display:wide", "sound:wide", "microphone:wide", "nightshift:wide", "focus:small", "darkmode", "hdr", "screenshot"], None);
            (p.vol, p.bright) = (None, Bright::Unsupported);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-custom2-{theme}.png")), &mut log);
            p.grid_sample(&["none"], None);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-empty-{theme}.png")), &mut log);
        }
        // A switch Windows refused: the note in the grid, the Bluetooth view and the Wi‑Fi panel.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            use crate::system::radio::Why;
            p.sample(dark);
            p.bt = Some(false);
            p.bt_refused = Some(Refusal { wifi: false, on: true, why: Why::Airplane });
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-refused-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bluetooth-refused-{theme}.png")), &mut log);
            p.wifi_refused = Some(Refusal { wifi: true, on: false, why: Why::Privacy });
            p.shot(&g, &pal, CcView::Main, 1.0, &dir.join(format!("cc-main-refused-both-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Wifi, 1.5, &dir.join(format!("cc-wifi-refused-{theme}.png")), &mut log);
            p.shot_kind(&g, &pal, PanelKind::Wifi, 1.5, &dir.join(format!("wifi-refused-{theme}.png")), &mut log);
        }
        // Display / Screen Mirroring edge states: Night Shift off, no HDR, one display, a mode
        // switch in flight, Night light unreadable.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.disp.night = Some(NightLight { on: false, schedule: None });
            p.disp.displays = Some(Displays { mode: Some(Mode::BuiltIn), count: 1, internal: true, hdr: None });
            p.disp.sinks = Some(Some(Vec::new()));
            p.shot(&g, &pal, CcView::Display, 1.5, &dir.join(format!("cc-display-off-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Mirror, 1.5, &dir.join(format!("cc-mirror-single-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-main-single-{theme}.png")), &mut log);
            p.disp.night = None;
            p.disp.displays = Some(Displays { mode: Some(Mode::Extend), count: 2, internal: false, hdr: None });
            p.disp.mode_pending = Some(Mode::Mirror);
            p.disp.sinks = None;
            p.shot(&g, &pal, CcView::Display, 1.5, &dir.join(format!("cc-display-nolink-{theme}.png")), &mut log);
            p.shot(&g, &pal, CcView::Mirror, 1.5, &dir.join(format!("cc-mirror-pending-{theme}.png")), &mut log);
        }
        // Bluetooth: discovery, the pairing sheets, a failure, device actions, the forget confirm.
        let bt_states = ["scanning", "nearby", "pinmatch", "displaypin", "pin", "failed", "actions", "actions-audio", "forget", "empty"];
        for (k, name) in bt_states.iter().enumerate() {
            if let Ok(mut p) = Panel::offscreen(&g, dark) {
                p.sample(dark);
                p.bt_sample(k);
                p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-bt-{name}-{theme}.png")), &mut log);
            }
        }
        // Halfway through the grid -> Bluetooth transition (height + cross-fade + slide).
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-anim-0-{theme}.png")), &mut log);
            let (prev, old_h) = (p.els.clone(), p.h);
            p.view = CcView::Bluetooth;
            p.relayout(&g, &pal);
            let t0 = Instant::now().checked_sub(std::time::Duration::from_millis(60)).unwrap_or_else(Instant::now);
            p.xfade = Some((t0, prev, 1.0));
            p.hanim = Some((t0, old_h));
            p.place();
            p.render(&g, &pal);
            let path = dir.join(format!("cc-anim-mid-{theme}.png"));
            match p.surf.save_png(&path) {
                Ok(()) => log.push_str(&format!("{}\n", path.display())),
                Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
            }
        }
        // Micro-animations: the opening bloom, a held slider (glass lens), a held switch knob,
        // a pressed + hovered module button.
        let save = |p: &Panel, name: &str, log: &mut String| {
            let path = dir.join(format!("cc-{name}-{theme}.png"));
            match p.surf.save_png(&path) {
                Ok(()) => log.push_str(&format!("{}\n", path.display())),
                Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
            }
        };
        for b in [0.3f32, 0.75] {
            if let Ok(mut p) = Panel::offscreen(&g, dark) {
                p.sample(dark);
                p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-bloom-base-{theme}.png")), &mut log);
                let mut sp = crate::ui::motion::Spring::at(b);
                sp.set(1.0);
                p.bloom = Some(sp);
                p.render(&g, &pal);
                save(&p, &format!("bloom-{}", (b * 100.0) as u32), &mut log);
            }
        }
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Main, 1.5, &dir.join(format!("cc-press-base-{theme}.png")), &mut log);
            p.drag = Some(A_VOL);
            p.pressed = Some(A_VOL);
            p.fx_step(0.0);
            p.render(&g, &pal);
            save(&p, "press-slider", &mut log);
            p.drag = None;
            p.pressed = Some(A_WIFI);
            p.hover = Some(A_WIFI);
            p.fx.clear();
            p.fx_step(0.0);
            p.render(&g, &pal);
            save(&p, "press-module", &mut log);
        }
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.shot(&g, &pal, CcView::Bluetooth, 1.5, &dir.join(format!("cc-press-base2-{theme}.png")), &mut log);
            let sw = p.els.iter().find_map(|e| match e {
                El::Switch { id, .. } => Some(*id),
                _ => None,
            });
            if let Some(id) = sw {
                p.pressed = Some(id);
                p.fx_step(0.0);
                p.render(&g, &pal);
                save(&p, "press-switch", &mut log);
            }
        }
        // This PC's real devices (read-only probe), at 100 % scale.
        if let Ok(mut p) = Panel::offscreen(&g, dark) {
            p.sample(dark);
            p.bt_list_ok = Some(probe.bt.is_some());
            p.bt_devs = probe.bt.clone().unwrap_or_default();
            p.bt_ops.clear();
            p.bt_failed = None;
            p.bt_scan = None;
            p.bt_near = near.clone().unwrap_or_default();
            p.outputs = probe.outputs.clone();
            p.hotspot = Some(probe.hotspot.clone());
            p.focus = probe.focus;
            for (v, name) in [(CcView::Main, "main"), (CcView::Bluetooth, "bluetooth"), (CcView::Sound, "sound"), (CcView::Hotspot, "hotspot")] {
                p.shot(&g, &pal, v, 1.0, &dir.join(format!("cc-real-{name}-{theme}.png")), &mut log);
            }
        }
    }
    glyph_sheet(&g, &dir.join("cc-glyphs.png"), &mut log);
    log
}

impl Panel {
    /// Sample state for the off-screen renders.
    pub(super) fn sample(&mut self, dark: bool) {
        let net = |ssid: &str, signal: u32, secure: bool, connected: bool| WifiNet {
            ssid: ssid.into(),
            raw: ssid.as_bytes().to_vec(),
            signal,
            secure,
            connected,
            profile: if connected { ssid.into() } else { String::new() },
            auth: if secure { 7 } else { 1 },
            cipher: if secure { 4 } else { 0 },
        };
        self.wifi = WifiState {
            present: true,
            radio_on: true,
            nets: vec![net("Home 5G", 92, true, true), net("LAPTOP-HOTSPOT 8128", 70, true, false), net("Warung Kopi Free WiFi", 45, false, false), net("IndiHome-7F21", 30, true, false)],
            scanning: false,
            denied: false,
            failed: false,
        };
        self.wifi_loaded = true;
        self.bt = Some(true);
        self.bt_loaded = true;
        self.bt_list_ok = Some(true);
        let dev = |id: &str, name: &str, connected: bool, kind: BtKind, audio: bool| BtDev { id: id.into(), name: name.into(), connected, kind, audio };
        self.bt_devs = vec![
            dev("a", "WH-1000XM4", true, BtKind::Headphones, true),
            dev("b", "MX Master 3S", true, BtKind::Mouse, false),
            dev("c", "Galaxy Buds2 Pro", false, BtKind::Headphones, true),
            dev("d", "JBL Flip 6", false, BtKind::Speaker, true),
            dev("e", "Keychron K2", false, BtKind::Keyboard, false),
        ];
        self.bt_ops = vec![("c".into(), true, Instant::now())];
        self.bt_failed = Some("d".into());
        let near = |id: &str, name: &str, kind: BtKind| Nearby { id: id.into(), name: name.into(), kind };
        self.bt_near = vec![
            near("n1", "Pixel 8 Pro", BtKind::Phone),
            near("n2", "Logitech K380", BtKind::Keyboard),
            near("n3", "Xbox Wireless Controller", BtKind::Gamepad),
            near("n4", "Soundcore Life Q30", BtKind::Headphones),
        ];
        self.bt_scan = Some(Instant::now());
        self.outputs = vec![
            AudioOut { id: "1".into(), name: "Speakers (Realtek(R) Audio)".into(), default: true, kind: OutKind::Speakers },
            AudioOut { id: "2".into(), name: "Headphones (WH-1000XM4)".into(), default: false, kind: OutKind::Headphones },
            AudioOut { id: "3".into(), name: "LG HDR WFHD (NVIDIA High Definition Audio)".into(), default: false, kind: OutKind::Display },
        ];
        self.outputs_loaded = true;
        self.hotspot = Some(Hotspot { supported: true, on: true, ssid: "LAPTOP-HOTSPOT 8128".into(), clients: 1, max: 8, note: String::new() });
        self.focus = Some(false);
        self.focus_loaded = true;
        self.dark = dark;
        self.vol = Some((0.62, false));
        self.bright = Bright::Value(0.7);
        self.disp.night = Some(NightLight { on: true, schedule: Some(display::Schedule { active: true, sunset: false, start: (21, 0), end: (7, 0), kelvin: None }) });
        self.disp.night_loaded = true;
        self.disp.displays = Some(Displays { mode: Some(Mode::Extend), count: 2, internal: true, hdr: Some(display::Hdr::sample(false, "LG HDR WFHD")) });
        self.disp.sinks = Some(Some(vec!["Living Room TV".into(), "Meeting Room Display".into()]));
        // A soft two-colour gradient as stand-in artwork.
        let n = 96u32;
        let mut px = Vec::with_capacity((n * n * 4) as usize);
        for y in 0..n {
            for x in 0..n {
                let t = (x + y) as f32 / (2 * n) as f32;
                let (r, g, b) = (0.95 - 0.5 * t, 0.35 + 0.2 * t, 0.45 + 0.45 * t);
                px.extend_from_slice(&[(b * 255.0) as u8, (g * 255.0) as u8, (r * 255.0) as u8, 255]);
            }
        }
        self.media = Some(MediaInfo {
            title: "Blinding Lights".into(),
            artist: "The Weeknd".into(),
            app: "Spotify".into(),
            playing: true,
            art: Some(devices::Art { size: n, px: std::sync::Arc::new(px) }),
            app_id: "Spotify.exe".into(),
            ..Default::default()
        });
        self.media_loaded = true;
    }

    /// Bluetooth states for the off-screen renders (on top of `sample`), by index into the
    /// `bt_states` names in `render_cc_shots`.
    pub(super) fn bt_sample(&mut self, k: usize) {
        // Quieter paired list, so each shot shows one thing.
        self.bt_ops.clear();
        self.bt_failed = None;
        let pair = |id: &str, name: &str, kind: BtKind, step: PairStep| Some(BtPair { seq: 1, id: id.into(), name: name.into(), kind, step });
        // Discovery pauses while pairing (a failed attempt lets it run again).
        if (1..=4).contains(&k) {
            self.bt_scan = None;
        }
        match k {
            // Just opened: searching, nothing found yet.
            0 => self.bt_near.clear(),
            // Devices found, one of them pairing, a keyboard that is off was clicked.
            1 => {
                self.bt_pair = pair("n2", "Logitech K380", BtKind::Keyboard, PairStep::Working);
                self.bt_hint = Some("e".into());
            }
            2 => self.bt_pair = pair("n1", "Pixel 8 Pro", BtKind::Phone, PairStep::Confirm("482913".into())),
            3 => self.bt_pair = pair("n2", "Logitech K380", BtKind::Keyboard, PairStep::Display("530216".into())),
            4 => self.bt_pair = pair("n4", "Soundcore Life Q30", BtKind::Headphones, PairStep::Pin("12".into())),
            5 => self.bt_pair = pair("n3", "Xbox Wireless Controller", BtKind::Gamepad, PairStep::Failed(Fail::NotReady)),
            6 => self.bt_sheet = Some(("b".into(), BtSheet::Actions)),
            7 => self.bt_sheet = Some(("a".into(), BtSheet::Actions)),
            8 => self.bt_sheet = Some(("a".into(), BtSheet::Forget)),
            // Searching for a while, nothing nearby, no paired devices.
            _ => {
                self.bt_near.clear();
                self.bt_devs.clear();
                self.bt_scan = Instant::now().checked_sub(std::time::Duration::from_secs(12));
            }
        }
    }

    /// A status panel other than Control Center (`--cc-render`), on the same plain backdrop.
    fn shot_kind(&mut self, g: &Gfx, pal: &Palette, kind: PanelKind, s: f32, path: &std::path::Path, log: &mut String) {
        self.kind = Some(kind);
        self.mon = RECT { left: 0, top: 0, right: 4000, bottom: 3000 };
        self.set_scale(s);
        self.anchor = (3000, 3000);
        self.top = 40;
        self.shot_bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
        set_sim_backdrop(self.shot_bg);
        self.relayout(g, pal);
        match self.surf.save_png(path) {
            Ok(()) => log.push_str(&format!("wrote {} ({}x{} px)\n", path.display(), self.surf.w, self.surf.h)),
            Err(e) => log.push_str(&format!("failed {}: {e}\n", path.display())),
        }
        set_sim_backdrop(None);
    }

    pub(super) fn shot(&mut self, g: &Gfx, pal: &Palette, v: CcView, s: f32, path: &std::path::Path, log: &mut String) {
        self.kind = Some(PanelKind::Control);
        self.view = v;
        self.mon = RECT { left: 0, top: 0, right: 4000, bottom: 3000 };
        self.set_scale(s);
        self.anchor = (3000, 3000);
        self.top = 40;
        // A plain "wallpaper" behind the glass (the live panel blurs the real one).
        self.shot_bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
        // The DWM face simulated over it (PNG only).
        set_sim_backdrop(self.shot_bg);
        self.relayout(g, pal);
        if std::env::var("AROOT_BENCH").is_ok_and(|v| v == "1") {
            // Cost of one full re-render (what every animation frame of this view pays).
            // The live path: no simulated backdrop (that is for PNGs only).
            set_sim_backdrop(None);
            let n = 60;
            let mut out = Vec::new();
            for cache in [false, true] {
                crate::ui::gfx::set_chrome_cache(cache);
                self.render(g, pal);
                let t0 = std::time::Instant::now();
                for _ in 0..n {
                    self.render(g, pal);
                }
                out.push(t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
                if std::env::var("AROOT_BENCH_PNG").is_ok() {
                    let _ = self.surf.save_png(&path.with_extension(if cache { "cached.png" } else { "direct.png" }));
                }
            }
            log.push_str(&format!("bench {:?}: {:.2} ms direct, {:.2} ms cached ({}x{} px)\n", v, out[0], out[1], self.surf.w, self.surf.h));
            set_sim_backdrop(self.shot_bg);
            self.render(g, pal);
        }
        match self.surf.save_png(path) {
            Ok(()) => log.push_str(&format!("{} ({}x{} px)\n", path.display(), self.surf.w, self.surf.h)),
            Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
        }
    }
}

/// Candidate Segoe Fluent / MDL2 glyphs with their code points (to pick icons by eye).
fn glyph_sheet(g: &Gfx, path: &std::path::Path, log: &mut String) {
    let cps: [u32; 40] = [
        0xE701, 0xE702, 0xE704, 0xE708, 0xE793, 0xE706, 0xF08C, 0xE7E8, 0xE771, 0xEF1F, 0xEC15, 0xE95A, 0xE8AF, 0xF57E, 0xE7F4, 0xE7F5, 0xE7F6, 0xE765, 0xE92E, 0xE962,
        0xE7FC, 0xE8EA, 0xE7F8, 0xE977, 0xE916, 0xE73E, 0xEC4F, 0xE8D6, 0xE90B, 0xE189, 0xE76C, 0xE76B, 0xE8A7, 0xE713, 0xEA8F, 0xE823, 0xE767, 0xE74F, 0xE995, 0xE15D,
    ];
    let Ok(surf) = Surface::new(g, 800, 360) else { return };
    let (Ok(icon), Ok(label)) = (g.icon_format(28.0), g.text_format(12.0, DWRITE_FONT_WEIGHT_NORMAL)) else { return };
    unsafe {
        let _ = label.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let rt: &ID2D1RenderTarget = &surf.rt;
        rt.BeginDraw();
        rt.Clear(Some(&col(1.0, 1.0, 1.0, 1.0)));
        if let Ok(b) = rt.CreateSolidColorBrush(&col(0.0, 0.0, 0.0, 1.0), None) {
            for (i, cp) in cps.iter().enumerate() {
                let (x, y) = ((i % 10) as f32 * 80.0, (i / 10) as f32 * 90.0);
                let mut buf = [0u16; 2];
                if let Some(ch) = char::from_u32(*cp) {
                    rt.DrawText(ch.encode_utf16(&mut buf), &icon, &rf(x, y + 8.0, x + 80.0, y + 56.0), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                }
                let t: Vec<u16> = format!("{cp:X}").encode_utf16().collect();
                rt.DrawText(&t, &label, &rf(x, y + 58.0, x + 80.0, y + 78.0), &b, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            }
        }
        let _ = rt.EndDraw(None, None);
    }
    match surf.save_png(path) {
        Ok(()) => log.push_str(&format!("{}\n", path.display())),
        Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Enlarged by Windows' text size on a 1080p display at 150 %: every view still fits under
    /// the menu bar, never smaller than at 100 %, and one that fits keeps its size.
    #[test]
    fn large_text_fits_the_display() {
        let g = Gfx::new().unwrap();
        let pal = Palette::new(true, 0.5, crate::config::Accent::Blue);
        let views = [CcView::Main, CcView::Bluetooth, CcView::Display, CcView::Wifi, CcView::Sound, CcView::Playing, CcView::Edit];
        for (kind, view) in views.map(|v| (PanelKind::Control, v)).into_iter().chain([(PanelKind::Wifi, CcView::Main), (PanelKind::Calendar, CcView::Main)]) {
            let mut p = Panel::offscreen(&g, true).unwrap();
            p.sample(true);
            p.bt_sample(4);
            p.mix_sample(&[("Spotify", 0.8, false), ("Discord", 0.5, false), ("Edge", 1.0, true), ("VLC", 0.4, false), ("Zoom", 0.4, false), ("Teams", 0.4, false)], &["Game"], &[("Array", true)]);
            (p.kind, p.view) = (Some(kind), view);
            p.mon = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
            (p.anchor, p.top) = ((1860, 1900), 42);
            (p.base, p.s) = (1.5, 1.5);
            p.relayout(&g, &pal);
            let (h100, s100) = (p.h, p.s);
            assert_eq!(s100, 1.5);
            p.s = 1.5 * 2.25;
            p.relayout(&g, &pal);
            assert!(p.s >= 1.5);
            assert!(p.s == 1.5 || p.h <= (1080 - 42) as f32 - 18.0, "{} px at scale {} ({h100} px at 100 %)", p.h, p.s);
            let s = p.s;
            p.relayout(&g, &pal);
            assert_eq!(p.s, s);
        }
    }
}
