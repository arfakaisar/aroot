//! Off-screen renders of the Wi‑Fi sheets and menus (`--wifi-render`).

use super::*;

/// `aroot --wifi-render <dir>`: the Wi‑Fi sheets, menus and states (light and dark, scale 1.5) to
/// PNGs without a window or any network change, plus sample profile XML to check by eye.
pub fn render_wifi_shots(dir: &std::path::Path) -> String {
    let mut log = String::new();
    if let Err(e) = std::fs::create_dir_all(dir) {
        return format!("cannot create {}: {e}\n", dir.display());
    }
    let g = match Gfx::new() {
        Ok(g) => g,
        Err(e) => return format!("Direct2D failed: {e}\n"),
    };
    let net = |ssid: &str, auth: i32| WifiNet { ssid: ssid.into(), raw: ssid.as_bytes().to_vec(), signal: 70, secure: true, auth, cipher: 4, ..Default::default() };
    for dark in [false, true] {
        let pal = Palette::new(dark, 0.5, crate::config::Accent::Blue);
        let theme = if dark { "dark" } else { "light" };
        let mut shot = |name: &str, kind: PanelKind, view: CcView, f: &dyn Fn(&mut Panel, &Gfx, &Palette)| {
            let Ok(mut p) = Panel::offscreen(&g, dark) else { return };
            p.sample(dark);
            p.kind = Some(kind);
            p.view = view;
            p.mon = RECT { left: 0, top: 0, right: 4000, bottom: 3000 };
            p.set_scale(1.5);
            p.anchor = (3000, 3000);
            p.top = 40;
            p.shot_bg = Some(if pal.dark { col(0.11, 0.13, 0.19, 1.0) } else { col(0.66, 0.74, 0.84, 1.0) });
            set_sim_backdrop(p.shot_bg);
            p.relayout(&g, &pal);
            f(&mut p, &g, &pal);
            p.relayout(&g, &pal);
            let path = dir.join(format!("wifi-{name}-{theme}.png"));
            match p.surf.save_png(&path) {
                Ok(()) => log.push_str(&format!("{} ({}x{} px)\n", path.display(), p.surf.w, p.surf.h)),
                Err(e) => log.push_str(&format!("{}: {e}\n", path.display())),
            }
        };
        let open = |p: &mut Panel, g: &Gfx, pal: &Palette, n: &WifiNet| {
            let _ = p.wifi_join_net(g, pal, n);
        };
        let typed = |p: &mut Panel, i: usize, t: &str| {
            if let Some(sh) = &mut p.wfx.sheet {
                let n = t.encode_utf16().count() as u32;
                sh.text[i] = t.into();
                sh.sel[i] = (n, n);
            }
        };
        let legion = net("LAPTOP-HOTSPOT 8128", 7);
        shot("list", PanelKind::Wifi, CcView::Main, &|_, _, _| {});
        // A long list: as it opens, scrolled (the bar shows), and the focus ring on a row.
        let many = |p: &mut Panel| {
            for i in 0..18u32 {
                p.wifi.nets.push(WifiNet { ssid: format!("Neighbour {}", i + 1), signal: 80 - i * 4, secure: i % 3 != 0, ..Default::default() });
            }
        };
        shot("many", PanelKind::Wifi, CcView::Main, &|p, _, _| many(p));
        shot("many-scrolled", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            many(p);
            p.relayout(g, pal);
            p.list_wheel(g, pal, (100.0, 260.0), -2.6);
        });
        shot("many-focus", PanelKind::Control, CcView::Wifi, &|p, g, pal| {
            many(p);
            p.relayout(g, pal);
            p.kbd_focus = Some(A_NET + 12);
            p.list_follow_focus(A_NET + 12);
        });
        shot("ethernet", PanelKind::Wifi, CcView::Main, &|p, _, _| p.wired = Some(("Ethernet".into(), "1 Gbps".into())));
        shot("password-empty", PanelKind::Wifi, CcView::Main, &|p, g, pal| open(p, g, pal, &legion));
        shot("password-typed", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            open(p, g, pal, &legion);
            typed(p, 0, "correct-horse1!");
        });
        shot("password-short", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            open(p, g, pal, &net("IndiHome-7F21", 9));
            typed(p, 0, "abc12");
        });
        shot("password-shown", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            open(p, g, pal, &legion);
            typed(p, 0, "correct-horse1!");
            if let Some(sh) = &mut p.wfx.sheet {
                sh.show_pw = true;
            }
        });
        shot("password-incorrect", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            open(p, g, pal, &legion);
            typed(p, 0, "correct-horse0");
            if let Some(sh) = &mut p.wfx.sheet {
                sh.error = Some(join_error(SheetKind::Password, JoinErr::Failed { reason: windows::Win32::NetworkManagement::WiFi::WLAN_REASON_CODE_MSMSEC_BASE + 25 }));
                sh.sel[0] = (0, 10);
            }
        });
        shot("password-wep", PanelKind::Wifi, CcView::Main, &|p, g, pal| open(p, g, pal, &WifiNet { cipher: 257, ..net("Rumah Lama", 1) }));
        shot("enterprise", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            open(p, g, pal, &net("Kampus-Secure", 6));
            typed(p, 0, "student@school.ac.id");
            typed(p, 1, "secret12");
            p.kbd_focus = Some(W_FIELD + 1);
        });
        shot("other", PanelKind::Wifi, CcView::Main, &|p, _, _| {
            p.wifi_open_other();
            typed(p, 0, "Lab Tersembunyi");
            typed(p, 1, "rahasia123");
            p.kbd_focus = Some(W_FIELD + 1);
        });
        shot("other-none", PanelKind::Wifi, CcView::Main, &|p, _, _| {
            p.wifi_open_other();
            if let Some(sh) = &mut p.wfx.sheet {
                sh.other_sec = 0;
            }
        });
        shot("other-security-menu", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            p.wifi_open_other();
            typed(p, 0, "Lab Tersembunyi");
            p.relayout(g, pal);
            let _ = p.wifi_click(g, pal, W_SEC);
        });
        shot("row-menu", PanelKind::Wifi, CcView::Main, &|p, g, pal| {
            p.relayout(g, pal);
            let (r, prof) = p.wfx.rows.first().cloned().unwrap_or((rf(0.0, 0.0, 0.0, 0.0), String::new()));
            p.wfx.menu = Some(Menu {
                kind: MenuKind::Network(prof),
                x: r.left + 120.0 * p.s,
                y: (r.top + r.bottom) / 2.0,
                min_w: 0.0,
                items: vec![
                    MItem { label: "Auto-Join".into(), check: true, enabled: true, sep_before: false },
                    MItem { label: "Forget This Network".into(), check: false, enabled: true, sep_before: true },
                ],
            });
            p.hover = Some(W_MENU + 1);
        });
        shot("connecting", PanelKind::Wifi, CcView::Main, &|p, _, _| {
            p.connecting = Some(("LAPTOP-HOTSPOT 8128".into(), Instant::now()));
            p.wfx.spin = Some(Instant::now());
        });
        shot("details", PanelKind::Wifi, CcView::Main, &|p, _, _| {
            p.wfx.alt = true;
            p.wfx.details = Some(Details {
                ip: "192.168.1.23".into(),
                router: "192.168.1.1".into(),
                security: "WPA2 Personal".into(),
                bssid: "a4:2b:b0:11:9c:3e".into(),
                channel: "149 (5 GHz)".into(),
                rssi: Some(-52),
                tx_mbps: 866,
                phy: "802.11ac",
            });
        });
        shot("cc-password", PanelKind::Control, CcView::Wifi, &|p, g, pal| {
            open(p, g, pal, &legion);
            typed(p, 0, "wrong-pass");
        });
    }
    // Sample profiles (no network is touched): check them with an XML parser.
    let req = |sec: Sec, key: &str, hidden: bool| JoinReq { ssid: "Café & <Lab>".into(), raw: "Café & <Lab>".as_bytes().to_vec(), sec, cipher: 4, key: key.into(), user: "KAMPUS\\student".into(), hidden, ..Default::default() };
    for (name, r) in [
        ("wpa2", req(Sec::Wpa2, "correct-horse1!", false)),
        ("wpa3", req(Sec::Wpa3, "correct-horse1!", false)),
        ("wep", req(Sec::Wep, "abcde", false)),
        ("open-hidden", req(Sec::Open, "", true)),
        ("enterprise", req(Sec::Wpa2Ent, "p@ss<word>", false)),
    ] {
        let path = dir.join(format!("profile-{name}.xml"));
        let _ = std::fs::write(&path, wlan::profile_xml(&r.ssid, &r));
        log.push_str(&format!("{}\n", path.display()));
    }
    let path = dir.join("profile-enterprise-user.xml");
    let _ = std::fs::write(&path, wlan::eap_user_xml("KAMPUS\\student", "p@ss<word>"));
    log.push_str(&format!("{}\n", path.display()));
    log
}
