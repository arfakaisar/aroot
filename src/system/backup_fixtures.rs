//! The backup files on users' disks, as Aroot writes them today (and wrote them before): each
//! must read, write back byte for byte, and restore exactly. These texts are never changed to
//! fit the code; a new format gets a new text beside them.

use crate::shell::takeover;
use crate::system::reg::{self, Data, Entry};
use crate::system::{apptitle, backup, toasts, tune};

fn e(key: &str, name: &str, data: Data) -> Entry {
    Entry { key: key.into(), name: name.into(), data }
}

/// `look-backup.json` and `notify-backup.json` (version 1): every type of value.
const VALUES: &str = r#"{
  "version": 1,
  "values": [
    {"key": "Control Panel\\Cursors", "name": "", "type": "sz", "data": "Windows \"Default\""},
    {"key": "Control Panel\\Cursors", "name": "Pin", "type": "none", "data": null},
    {"key": "Control Panel\\Cursors", "name": "Arrow", "type": "expand_sz", "data": "%SystemRoot%\\cursors\\aero_arrow.cur"},
    {"key": "Software\\Microsoft\\Windows\\DWM", "name": "AccentColor", "type": "dword", "data": 4292114432},
    {"key": "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent", "name": "AccentPalette", "type": "binary", "data": "99ebff00f7630c00"},
    {"key": "Control Panel\\Desktop", "name": "List", "type": "reg7", "data": "610000006200000000000000"},
    {"key": "Control Panel\\Desktop", "name": "Tab\u0009é", "type": "reg11", "data": "0100000000000000"}
  ]
}
"#;

fn values() -> Vec<Entry> {
    vec![
        e("Control Panel\\Cursors", "", Data::Sz("Windows \"Default\"".into())),
        e("Control Panel\\Cursors", "Pin", Data::None),
        e("Control Panel\\Cursors", "Arrow", Data::ExpandSz("%SystemRoot%\\cursors\\aero_arrow.cur".into())),
        e("Software\\Microsoft\\Windows\\DWM", "AccentColor", Data::Dword(0xFFD4_7800)),
        e("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent", "AccentPalette", Data::Binary(vec![0x99, 0xEB, 0xFF, 0, 0xF7, 0x63, 0x0C, 0])),
        e("Control Panel\\Desktop", "List", Data::Raw(7, vec![0x61, 0, 0, 0, 0x62, 0, 0, 0, 0, 0, 0, 0])),
        e("Control Panel\\Desktop", "Tab\té", Data::Raw(11, vec![1, 0, 0, 0, 0, 0, 0, 0])),
    ]
}

#[test]
fn look_and_notify() {
    assert_eq!(backup::parse_values(VALUES), Some(values()));
    assert_eq!(backup::render_values(&values()), VALUES);
}

/// `takeover-backup.json`, version 1 (no policies).
const TAKEOVER_1: &str = r#"{
  "version": 1,
  "written": "XSDANQT",
  "values": [
    {"key": "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced", "name": "DisabledHotkeys", "type": "sz", "data": "X"},
    {"key": "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced", "name": "HideIcons", "type": "dword", "data": 1},
    {"key": "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced", "name": "TaskbarDa", "type": "none", "data": null}
  ]
}
"#;

/// Version 2, a turn-off that stopped half way.
const TAKEOVER_2: &str = r#"{
  "version": 2,
  "written": "SDANQT",
  "values": [
    {"key": "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced", "name": "DisabledHotkeys", "type": "none", "data": null}
  ],
  "policies": [
    {"key": "Software\\Policies\\Microsoft\\Windows\\Explorer", "name": "DisableControlCenter", "type": "none", "data": null}
  ],
  "created": ["Software\\Policies\\Microsoft\\Windows\\Explorer"],
  "hotkeys_restored": true
}
"#;

#[test]
fn take_over() {
    let adv = takeover::ADVANCED;
    let one = takeover::Backup {
        written: "XSDANQT".into(),
        values: vec![e(adv, "DisabledHotkeys", Data::Sz("X".into())), e(adv, "HideIcons", Data::Dword(1)), e(adv, "TaskbarDa", Data::None)],
        policies: vec![],
        created: vec![],
        hotkeys_back: false,
    };
    assert_eq!(takeover::parse(TAKEOVER_1), Some(one));
    let two = takeover::Backup {
        written: "SDANQT".into(),
        values: vec![e(adv, "DisabledHotkeys", Data::None)],
        policies: vec![e(takeover::POLICY_KEY, "DisableControlCenter", Data::None)],
        created: vec![takeover::POLICY_KEY.into()],
        hotkeys_back: true,
    };
    assert_eq!(takeover::parse(TAKEOVER_2), Some(two.clone()));
    assert_eq!(takeover::render(&two), TAKEOVER_2);
    // The switch on: the line about the hotkeys is not there.
    let on = TAKEOVER_2.replace(",\n  \"hotkeys_restored\": true", "");
    let b = takeover::Backup { hotkeys_back: false, ..two };
    assert_eq!(takeover::parse(&on), Some(b.clone()));
    assert_eq!(takeover::render(&b), on);
}

/// `tune-backup.json` (version 1).
const TUNE: &str = r#"{
  "version": 1,
  "tweaks": [
  {"id": "tips", "created": [], "values": [
    {"key": "HKCU\\Software\\Aroot-test\\K", "name": "Present", "type": "reg11", "data": "0100000000000000"}
  ]},
  {"id": "widgets", "created": ["HKCU\\Software\\Aroot-test\\K\\made"], "values": [
    {"key": "HKCU\\Software\\Aroot-test\\K", "name": "Missing", "type": "none", "data": null},
    {"key": "HKCU\\Software\\Aroot-test\\K\\made", "name": "New", "type": "none", "data": null}
  ]}
  ]
}
"#;

#[test]
fn tune_tweaks() {
    let k = "HKCU\\Software\\Aroot-test\\K";
    let made = format!("{k}\\made");
    let b = vec![
        tune::Saved { id: "tips".into(), values: vec![e(k, "Present", Data::Raw(11, vec![1, 0, 0, 0, 0, 0, 0, 0]))], created: vec![] },
        tune::Saved { id: "widgets".into(), values: vec![e(k, "Missing", Data::None), e(&made, "New", Data::None)], created: vec![made.clone()] },
    ];
    assert_eq!(tune::parse(TUNE), Some(b.clone()));
    assert_eq!(tune::render(&b), TUNE);
}

/// `apptitle-backup.json` (version 1).
const APPTITLE: &str = r#"{
  "version": 1,
  "files": [
    {"id": "terminal-tabs", "file": "C:\\Users\\a b\\settings.json", "kind": "json", "key": "useAcrylicInTabRow", "prior": "true", "created": false},
    {"id": "firefox", "file": "C:\\p\\user.js", "kind": "userjs", "key": "browser.tabs.inTitlebar", "prior": null, "created": true},
    {"id": "firefox", "file": "C:\\p\\prefs.js", "kind": "prefsjs", "key": "browser.tabs.inTitlebar", "prior": "user_pref(\"browser.tabs.inTitlebar\", 1);", "created": false}
  ]
}
"#;

#[test]
fn app_title_bars() {
    let s = |id: &str, file: &str, kind: &str, key: &str, prior: Option<&str>, created| apptitle::Saved { id: id.into(), file: file.into(), kind: kind.into(), key: key.into(), prior: prior.map(String::from), created };
    let b = vec![
        s("terminal-tabs", "C:\\Users\\a b\\settings.json", "json", "useAcrylicInTabRow", Some("true"), false),
        s("firefox", "C:\\p\\user.js", "userjs", "browser.tabs.inTitlebar", None, true),
        s("firefox", "C:\\p\\prefs.js", "prefsjs", "browser.tabs.inTitlebar", Some("user_pref(\"browser.tabs.inTitlebar\", 1);"), false),
    ];
    assert_eq!(apptitle::parse(APPTITLE), Some(b.clone()));
    assert_eq!(apptitle::render(&b), APPTITLE);
}

/// Files from the disk put real values back, type and bytes included (under a key of the tests).
#[test]
fn files_restore_the_registry() {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegDeleteKeyW, RegDeleteTreeW, HKEY_CURRENT_USER};
    let base = format!("Software\\Aroot-test\\backup-{}", std::process::id());
    let esc = base.replace('\\', "\\\\");
    let dir = std::env::temp_dir().join(format!("aroot-backup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |key: &str, name: &str, d: Data| assert!(reg::write(&e(key, name, d)));

    // notify: every type, over whatever is there now; a value that was missing goes.
    let file = dir.join("notify.json");
    std::fs::write(&file, VALUES.replace("{\"key\": \"", &format!("{{\"key\": \"{esc}\\\\"))).unwrap();
    for v in values() {
        write(&format!("{base}\\{}", v.key), &v.name, Data::Dword(0));
    }
    assert!(toasts::restore_at(&file));
    for v in values() {
        assert_eq!(reg::read_exact(&format!("{base}\\{}", v.key), &v.name), Ok(v.data), "{}\\{}", v.key, v.name);
    }
    assert!(!file.exists());

    // tune: the values, and the key Aroot made.
    let file = dir.join("tune.json");
    std::fs::write(&file, TUNE.replace("Software\\\\Aroot-test\\\\K", &format!("{esc}\\\\tune"))).unwrap();
    for (k, n) in [("tune", "Present"), ("tune", "Missing"), ("tune\\made", "New")] {
        write(&format!("{base}\\{k}"), n, Data::Dword(0));
    }
    let r = tune::restore_at(None, &file, false).unwrap();
    assert_eq!(r.done, ["tips", "widgets"]);
    assert_eq!(reg::read_exact(&format!("{base}\\tune"), "Present"), Ok(Data::Raw(11, vec![1, 0, 0, 0, 0, 0, 0, 0])));
    assert_eq!(reg::read_exact(&format!("{base}\\tune"), "Missing"), Ok(Data::None));
    assert!(!file.exists());

    // take over, the first version.
    let file = dir.join("takeover.json");
    std::fs::write(&file, TAKEOVER_1).unwrap();
    let key = format!("{base}\\Advanced");
    write(&key, "DisabledHotkeys", Data::Sz("XSDANQT".into()));
    assert_eq!(takeover::disable_at(&key, &file), Ok(true));
    assert_eq!(reg::read_exact(&key, "DisabledHotkeys"), Ok(Data::Sz("X".into())));
    assert!(!file.exists());

    let _ = std::fs::remove_dir_all(&dir);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(base.as_str()));
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, windows::core::w!("Software\\Aroot-test"));
    }
}
