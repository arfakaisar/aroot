//! Joining Wi‑Fi networks from aroot's own UI (no Windows flyout): WLAN profiles for new
//! networks (open, OWE, WEP, WPA/WPA2/WPA3 Personal, WPA/WPA2/WPA3 Enterprise with
//! PEAP‑MSCHAPv2), hidden networks, Forget This Network, Auto-Join and the Option-click details.
//!
//! Everything runs on the `NET` worker (see `controls.rs`) and reports back as `Res::Wlan`.
//! A join saves a profile, connects, and watches the outcome on its own short-lived WLAN handle
//! (so the outcome is handled even if the panel closes meanwhile): a failure or a timeout deletes
//! the profile again, so a wrong password is never remembered. The watch ends with the attempt.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

use windows::core::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

use super::controls::{after, post, with_wlan, xml_escape, Res, Wlan, NET};
use crate::util::{from_wide, log};

/// A join that hasn't connected after this long failed (its profile is deleted).
pub const JOIN_TIMEOUT_MS: u32 = 30_000;
const ERROR_ALREADY_EXISTS: u32 = 183;

/// Security of a network, as the scan reports it (or as picked in Join Other Network).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Sec {
    #[default]
    Open,
    /// Enhanced Open (no password).
    Owe,
    Wep,
    Wpa,
    Wpa2,
    Wpa3,
    WpaEnt,
    Wpa2Ent,
    Wpa3Ent,
    /// WPA3-Enterprise 192-bit (certificates only) or a vendor method: Windows' own UI.
    Unsupported,
}

impl Sec {
    /// From the scan's default auth / cipher algorithm and its privacy bit.
    pub fn from_scan(auth: i32, cipher: i32, secure: bool) -> Sec {
        match DOT11_AUTH_ALGORITHM(auth) {
            DOT11_AUTH_ALGO_80211_OPEN => {
                let wep = [DOT11_CIPHER_ALGO_WEP, DOT11_CIPHER_ALGO_WEP40, DOT11_CIPHER_ALGO_WEP104].contains(&DOT11_CIPHER_ALGORITHM(cipher));
                if wep || secure {
                    Sec::Wep
                } else {
                    Sec::Open
                }
            }
            DOT11_AUTH_ALGO_80211_SHARED_KEY => Sec::Wep,
            DOT11_AUTH_ALGO_WPA => Sec::WpaEnt,
            DOT11_AUTH_ALGO_WPA_PSK => Sec::Wpa,
            DOT11_AUTH_ALGO_RSNA => Sec::Wpa2Ent,
            DOT11_AUTH_ALGO_RSNA_PSK => Sec::Wpa2,
            DOT11_AUTH_ALGO_WPA3_SAE => Sec::Wpa3,
            DOT11_AUTH_ALGO_OWE => Sec::Owe,
            DOT11_AUTH_ALGO_WPA3_ENT => Sec::Wpa3Ent,
            // A scan that reports no algorithm (some drivers): the privacy bit decides.
            _ if auth == 0 => {
                if secure {
                    Sec::Wpa2
                } else {
                    Sec::Open
                }
            }
            _ => Sec::Unsupported,
        }
    }

    /// The name macOS uses in "requires a WPA2 password".
    pub fn name(self) -> &'static str {
        match self {
            Sec::Wep => "WEP",
            Sec::Wpa | Sec::WpaEnt => "WPA",
            Sec::Wpa2 | Sec::Wpa2Ent => "WPA2",
            Sec::Wpa3 | Sec::Wpa3Ent => "WPA3",
            Sec::Open | Sec::Owe | Sec::Unsupported => "",
        }
    }

    pub fn enterprise(self) -> bool {
        matches!(self, Sec::WpaEnt | Sec::Wpa2Ent | Sec::Wpa3Ent)
    }

    /// A password must be typed (personal networks).
    pub fn needs_key(self) -> bool {
        matches!(self, Sec::Wep | Sec::Wpa | Sec::Wpa2 | Sec::Wpa3)
    }

    /// (authentication, encryption, 802.1X) for the profile XML.
    fn auth_enc(self, cipher: i32, shared_wep: bool) -> (&'static str, &'static str, bool) {
        let enc = match DOT11_CIPHER_ALGORITHM(cipher) {
            DOT11_CIPHER_ALGO_TKIP => "TKIP",
            DOT11_CIPHER_ALGO_GCMP => "GCMP",
            DOT11_CIPHER_ALGO_GCMP_256 => "GCMP256",
            _ => "AES",
        };
        match self {
            Sec::Open | Sec::Unsupported => ("open", "none", false),
            Sec::Owe => ("OWE", "AES", false),
            Sec::Wep => (if shared_wep { "shared" } else { "open" }, "WEP", false),
            Sec::Wpa => ("WPAPSK", enc, false),
            Sec::Wpa2 => ("WPA2PSK", enc, false),
            Sec::Wpa3 => ("WPA3SAE", "AES", false),
            Sec::WpaEnt => ("WPA", enc, true),
            Sec::Wpa2Ent => ("WPA2", enc, true),
            Sec::Wpa3Ent => ("WPA3ENT", enc, true),
        }
    }
}

fn is_hex(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn printable(s: &str) -> bool {
    s.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

/// Is `key` a valid password for `sec`? WPA/WPA2: 8–63 printable ASCII characters or 64 hex
/// digits; WPA3 (SAE): 8–63 characters (no hex key form); WEP: 5 / 13 characters or 10 / 26 hex.
pub fn key_ok(sec: Sec, key: &str) -> bool {
    let n = key.len();
    match sec {
        Sec::Wpa | Sec::Wpa2 => ((8..=63).contains(&n) && printable(key)) || (n == 64 && is_hex(key)),
        Sec::Wpa3 => (8..=63).contains(&n) && printable(key),
        Sec::Wep => ((n == 5 || n == 13) && printable(key)) || ((n == 10 || n == 26) && is_hex(key)),
        Sec::WpaEnt | Sec::Wpa2Ent | Sec::Wpa3Ent => !key.is_empty(),
        Sec::Open | Sec::Owe | Sec::Unsupported => true,
    }
}

/// What to join.
#[derive(Clone, Debug, Default)]
pub struct JoinReq {
    pub ssid: String,
    /// SSID bytes as broadcast (UTF-8 of the typed name for a hidden network).
    pub raw: Vec<u8>,
    pub sec: Sec,
    pub cipher: i32,
    /// WEP with shared-key authentication.
    pub shared_wep: bool,
    pub key: String,
    /// Enterprise: user name (`DOMAIN\user` sets the logon domain).
    pub user: String,
    /// Not broadcast (Join Other Network).
    pub hidden: bool,
}

/// Why a join failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JoinErr {
    NoAdapter,
    /// Windows refused the profile (policy, bad key format).
    Profile,
    /// The connection request was refused right away.
    Connect,
    /// The network answered with a failure (`reason` = WLAN reason code, 0 = timed out).
    Failed { reason: u32 },
}

impl JoinErr {
    /// A security failure: almost always a wrong password / user name.
    pub fn bad_key(self) -> bool {
        matches!(self, JoinErr::Failed { reason } if (WLAN_REASON_CODE_MSMSEC_BASE..=WLAN_REASON_CODE_MSMSEC_BASE + 0xFFFF).contains(&reason))
    }
}

/// Connection details (Option-click).
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub ip: String,
    pub router: String,
    pub security: String,
    pub bssid: String,
    pub channel: String,
    pub rssi: Option<i32>,
    pub tx_mbps: u32,
    pub phy: &'static str,
}

/// Results of this module's jobs (`Res::Wlan`).
#[derive(Clone, Debug)]
pub enum WlanRes {
    /// The join failed (its profile, if any, is already deleted).
    JoinFailed { ssid: String, err: JoinErr },
    /// Joined: the profile stays (Auto-Join on, like macOS).
    Joined { ssid: String },
    /// Auto-Join of a saved network (`auto` = None: couldn't read it; `editable` = false: a
    /// policy profile).
    Profile { name: String, auto: Option<bool>, editable: bool },
    Forgot { ok: bool },
    Details(Option<Details>),
}

// ---------------------------------------------------------------- profile XML

/// A WLAN profile for `req` saved under `name`. The key is in plain text (`protected` false):
/// Windows encrypts it when it saves the profile.
pub fn profile_xml(name: &str, req: &JoinReq) -> String {
    let hex: String = req.raw.iter().map(|b| format!("{b:02X}")).collect();
    let n = xml_escape(name);
    let ssid_name = xml_escape(&req.ssid);
    let (auth, enc, onex) = req.sec.auth_enc(req.cipher, req.shared_wep);
    let hidden = if req.hidden { "<nonBroadcast>true</nonBroadcast>" } else { "" };
    let mut sec = format!("<authEncryption><authentication>{auth}</authentication><encryption>{enc}</encryption><useOneX>{onex}</useOneX></authEncryption>");
    if req.sec.needs_key() {
        let hex_psk = matches!(req.sec, Sec::Wpa | Sec::Wpa2) && req.key.len() == 64 && is_hex(&req.key);
        let key_type = if req.sec == Sec::Wep || hex_psk { "networkKey" } else { "passPhrase" };
        sec.push_str(&format!(
            "<sharedKey><keyType>{key_type}</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>",
            xml_escape(&req.key)
        ));
    }
    if onex {
        sec.push_str(PEAP_MSCHAPV2);
    }
    format!(
        "<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{n}</name>\
         <SSIDConfig><SSID><hex>{hex}</hex><name>{ssid_name}</name></SSID>{hidden}</SSIDConfig><connectionType>ESS</connectionType>\
         <connectionMode>auto</connectionMode><MSM><security>{sec}</security></MSM></WLANProfile>"
    )
}

/// 802.1X with PEAP and EAP-MSCHAPv2 inside (what most WPA2-Enterprise networks use: schools,
/// offices, eduroam). The server certificate is still validated by Windows (no silent trust).
const PEAP_MSCHAPV2: &str = "<OneX xmlns=\"http://www.microsoft.com/networking/OneX/v1\"><cacheUserData>true</cacheUserData><authMode>user</authMode><EAPConfig>\
<EapHostConfig xmlns=\"http://www.microsoft.com/provisioning/EapHostConfig\"><EapMethod>\
<Type xmlns=\"http://www.microsoft.com/provisioning/EapCommon\">25</Type>\
<VendorId xmlns=\"http://www.microsoft.com/provisioning/EapCommon\">0</VendorId>\
<VendorType xmlns=\"http://www.microsoft.com/provisioning/EapCommon\">0</VendorType>\
<AuthorId xmlns=\"http://www.microsoft.com/provisioning/EapCommon\">0</AuthorId></EapMethod>\
<Config xmlns=\"http://www.microsoft.com/provisioning/EapHostConfig\"><Eap xmlns=\"http://www.microsoft.com/provisioning/BaseEapConnectionPropertiesV1\"><Type>25</Type>\
<EapType xmlns=\"http://www.microsoft.com/provisioning/MsPeapConnectionPropertiesV1\"><ServerValidation>\
<DisableUserPromptForServerValidation>false</DisableUserPromptForServerValidation><ServerNames></ServerNames></ServerValidation>\
<FastReconnect>true</FastReconnect><InnerEapOptional>false</InnerEapOptional>\
<Eap xmlns=\"http://www.microsoft.com/provisioning/BaseEapConnectionPropertiesV1\"><Type>26</Type>\
<EapType xmlns=\"http://www.microsoft.com/provisioning/MsChapV2ConnectionPropertiesV1\"><UseWinLogonCredentials>false</UseWinLogonCredentials></EapType></Eap>\
<EnableQuarantineChecks>false</EnableQuarantineChecks><RequireCryptoBinding>false</RequireCryptoBinding></EapType></Eap></Config>\
</EapHostConfig></EAPConfig></OneX>";

/// The user's credentials for PEAP-MSCHAPv2 (`WlanSetProfileEapXmlUserData`).
pub fn eap_user_xml(user: &str, password: &str) -> String {
    let (domain, name) = match user.split_once('\\') {
        Some((d, u)) => (d, u),
        None => ("", user),
    };
    format!(
        "<?xml version=\"1.0\"?><EapHostUserCredentials xmlns=\"http://www.microsoft.com/provisioning/EapHostUserCredentials\" \
         xmlns:eapCommon=\"http://www.microsoft.com/provisioning/EapCommon\" xmlns:baseEap=\"http://www.microsoft.com/provisioning/BaseEapMethodUserCredentials\">\
         <EapMethod><eapCommon:Type>25</eapCommon:Type><eapCommon:AuthorId>0</eapCommon:AuthorId></EapMethod>\
         <Credentials xmlns:eapUser=\"http://www.microsoft.com/provisioning/EapUserPropertiesV1\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" \
         xmlns:baseEap=\"http://www.microsoft.com/provisioning/BaseEapUserPropertiesV1\" xmlns:MsPeap=\"http://www.microsoft.com/provisioning/MsPeapUserPropertiesV1\" \
         xmlns:MsChapV2=\"http://www.microsoft.com/provisioning/MsChapV2UserPropertiesV1\">\
         <baseEap:Eap><baseEap:Type>25</baseEap:Type><MsPeap:EapType><baseEap:Eap><baseEap:Type>26</baseEap:Type><MsChapV2:EapType>\
         <MsChapV2:Username>{}</MsChapV2:Username><MsChapV2:Password>{}</MsChapV2:Password><MsChapV2:LogonDomain>{}</MsChapV2:LogonDomain>\
         </MsChapV2:EapType></baseEap:Eap></MsPeap:EapType></baseEap:Eap></Credentials></EapHostUserCredentials>",
        xml_escape(name),
        xml_escape(password),
        xml_escape(domain)
    )
}

// ---------------------------------------------------------------- join

/// The join being watched (NET worker only).
struct Pending {
    ssid: String,
    profile: String,
    gen: u32,
    /// Our own handle with the notification callback; dropping it unregisters.
    _watch: Option<Wlan>,
}

thread_local! {
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}
/// A join is being watched (NET worker only): the worker must not exit idle meanwhile.
pub(crate) fn join_pending() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}

/// SSID bytes + generation of the watched join (read by the WLAN callback thread).
static WATCH: Mutex<Option<(Vec<u8>, u32)>> = Mutex::new(None);
static GEN: AtomicU32 = AtomicU32::new(0);

fn ssid_struct(raw: &[u8]) -> DOT11_SSID {
    let n = raw.len().min(32);
    let mut s = DOT11_SSID { uSSIDLength: n as u32, ..Default::default() };
    s.ucSSID[..n].copy_from_slice(&raw[..n]);
    s
}

/// Called on a WLAN service thread: only queue work.
unsafe extern "system" fn join_notify(d: *mut L2_NOTIFICATION_DATA, _ctx: *mut core::ffi::c_void) {
    let Some(d) = d.as_ref() else { return };
    if d.NotificationSource != WLAN_NOTIFICATION_SOURCE_ACM
        || d.NotificationCode as i32 != wlan_notification_acm_connection_complete.0
        || d.pData.is_null()
        || (d.dwDataSize as usize) < std::mem::offset_of!(WLAN_CONNECTION_NOTIFICATION_DATA, dwFlags)
    {
        return;
    }
    let c = &*(d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA);
    let len = (c.dot11Ssid.uSSIDLength as usize).min(32);
    let gen = match &*WATCH.lock().unwrap_or_else(|e| e.into_inner()) {
        Some((raw, gen)) if raw.as_slice() == &c.dot11Ssid.ucSSID[..len] => *gen,
        _ => return,
    };
    let reason = c.wlanReasonCode;
    NET.run(move || finish(gen, (reason == WLAN_REASON_CODE_SUCCESS).then_some(()).ok_or(reason)));
}

/// The watched join ended: success keeps the profile, anything else deletes it.
fn finish(gen: u32, outcome: std::result::Result<(), u32>) {
    let Some(p) = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        (p.as_ref().map(|x| x.gen) == Some(gen)).then(|| p.take()).flatten()
    }) else {
        return;
    };
    *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = None;
    // A timeout (reason 0) may still have connected without telling us.
    let outcome = match outcome {
        Err(0) if connected_profile().as_deref() == Some(p.profile.as_str()) => Ok(()),
        o => o,
    };
    match outcome {
        Ok(()) => post(Res::Wlan(WlanRes::Joined { ssid: p.ssid })),
        Err(reason) => {
            delete(&p.profile);
            post(Res::Wlan(WlanRes::JoinFailed { ssid: p.ssid, err: JoinErr::Failed { reason } }));
        }
    }
    // Dropping `p` closes the watch handle (we are on NET, not in its callback).
}

/// Profile name of the current connection.
fn connected_profile() -> Option<String> {
    with_wlan(|w| unsafe {
        let g = w.iface()?;
        let (mut size, mut data) = (0u32, std::ptr::null_mut());
        if WlanQueryInterface(w.0, &g, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) != 0 || data.is_null() {
            return None;
        }
        let a = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
        let r = (a.isState == wlan_interface_state_connected).then(|| from_wide(&a.strProfileName));
        WlanFreeMemory(data);
        r
    })
    .flatten()
}

fn delete(profile: &str) {
    let ok = with_wlan(|w| unsafe {
        let Some(g) = w.iface() else { return false };
        WlanDeleteProfile(w.0, &g, &HSTRING::from(profile), None) == 0
    });
    if ok != Some(true) {
        log(&format!("wlan: could not delete the profile of a failed join ({profile})"));
    }
}

/// Save a profile for `req` and connect -> `WlanRes::Joined` or `JoinFailed`
/// (a failure / timeout deletes the profile again).
pub fn join(req: JoinReq) {
    NET.run(move || {
        // A join still in flight is replaced: it failed unless it connected.
        if let Some(gen) = PENDING.with(|p| p.borrow().as_ref().map(|p| p.gen)) {
            finish(gen, Err(0));
        }
        match with_wlan(|w| start(w, &req)).unwrap_or(Err(JoinErr::NoAdapter)) {
            // The outcome follows as `Joined` / `JoinFailed`.
            Ok(_) => {}
            Err(err) => post(Res::Wlan(WlanRes::JoinFailed { ssid: req.ssid, err })),
        }
    });
}

fn start(w: &Wlan, req: &JoinReq) -> std::result::Result<String, JoinErr> {
    unsafe {
        let g = w.iface().ok_or(JoinErr::NoAdapter)?;
        // The profile is named after the network (as Windows does); a name taken by another
        // network's profile gets a number.
        let mut saved = None;
        for k in 1..=4 {
            let name = if k == 1 { req.ssid.clone() } else { format!("{} {k}", req.ssid) };
            let xml = profile_xml(&name, req);
            let mut reason = 0u32;
            let r = WlanSetProfile(w.0, &g, 0, &HSTRING::from(xml), PCWSTR::null(), false, None, &mut reason);
            if r == 0 {
                saved = Some(name);
                break;
            }
            if r != ERROR_ALREADY_EXISTS {
                log(&format!("wlan: WlanSetProfile failed: {r} (reason {reason})"));
                return Err(JoinErr::Profile);
            }
        }
        let name = saved.ok_or(JoinErr::Profile)?;
        if req.sec.enterprise() {
            let r = WlanSetProfileEapXmlUserData(w.0, &g, &HSTRING::from(name.as_str()), WLAN_SET_EAPHOST_FLAGS(0), &HSTRING::from(eap_user_xml(&req.user, &req.key)), None);
            if r != 0 {
                log(&format!("wlan: WlanSetProfileEapXmlUserData failed: {r}"));
                let _ = WlanDeleteProfile(w.0, &g, &HSTRING::from(name.as_str()), None);
                return Err(JoinErr::Profile);
            }
        }
        // Watch the outcome before connecting (the notification can be quick).
        let gen = GEN.fetch_add(1, Ordering::AcqRel) + 1;
        let watch = Wlan::open().filter(|h| WlanRegisterNotification(h.0, WLAN_NOTIFICATION_SOURCE_ACM, true, Some(join_notify), None, None, None) == 0);
        *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = Some((req.raw.clone(), gen));
        let pname = HSTRING::from(name.as_str());
        let mut ssid = ssid_struct(&req.raw);
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(pname.as_ptr()),
            pDot11Ssid: &mut ssid,
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_infrastructure,
            dwFlags: if req.hidden { WLAN_CONNECTION_HIDDEN_NETWORK } else { 0 },
        };
        if WlanConnect(w.0, &g, &params, None) != 0 {
            *WATCH.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = WlanDeleteProfile(w.0, &g, &pname, None);
            return Err(JoinErr::Connect);
        }
        PENDING.with(|p| *p.borrow_mut() = Some(Pending { ssid: req.ssid.clone(), profile: name.clone(), gen, _watch: watch }));
        // Without an answer in time the attempt failed (a thread-pool timer; NET stays up while
        // the join is pending, see `join_pending`).
        if !after(JOIN_TIMEOUT_MS, move || NET.run(move || finish(gen, Err(0)))) {
            log("wlan: could not start the join timeout");
        }
        Ok(name)
    }
}

// ---------------------------------------------------------------- saved networks

/// Read a saved profile: (XML, flags) — the key stays encrypted (no admin, no plain text).
unsafe fn get_profile(w: &Wlan, g: &GUID, name: &str) -> Option<(String, u32)> {
    let mut xml = PWSTR::null();
    let mut flags = 0u32;
    if WlanGetProfile(w.0, g, &HSTRING::from(name), None, &mut xml, Some(&mut flags), None) != 0 || xml.is_null() {
        return None;
    }
    let s = xml.to_string().ok();
    WlanFreeMemory(xml.0 as _);
    s.map(|s| (s, flags))
}

/// `<connectionMode>auto</connectionMode>` → Some(true).
fn auto_of(xml: &str) -> Option<bool> {
    let a = xml.find("<connectionMode>")? + "<connectionMode>".len();
    let b = a + xml[a..].find("</connectionMode>")?;
    Some(xml[a..b].trim() == "auto")
}

/// Auto-Join state of a saved network -> `WlanRes::Profile`.
pub fn profile_info(name: String) {
    NET.run(move || {
        let r = with_wlan(|w| unsafe { w.iface().and_then(|g| get_profile(w, &g, &name)) }).flatten();
        let (auto, editable) = match &r {
            Some((xml, flags)) => (auto_of(xml), flags & WLAN_PROFILE_GROUP_POLICY == 0),
            None => (None, false),
        };
        post(Res::Wlan(WlanRes::Profile { name, auto, editable }));
    });
}

/// Turn Auto-Join on / off: the profile is written back as Windows returned it (its key stays
/// encrypted for this user) with only `connectionMode` changed -> `WlanRes::Profile`.
pub fn set_auto_join(name: String, on: bool) {
    NET.run(move || {
        let auto = with_wlan(|w| unsafe {
            let g = w.iface()?;
            let (xml, flags) = get_profile(w, &g, &name)?;
            let (from, to) = if on { ("<connectionMode>manual</connectionMode>", "<connectionMode>auto</connectionMode>") } else { ("<connectionMode>auto</connectionMode>", "<connectionMode>manual</connectionMode>") };
            if xml.contains(from) {
                let mut reason = 0u32;
                let r = WlanSetProfile(w.0, &g, flags & WLAN_PROFILE_USER, &HSTRING::from(xml.replacen(from, to, 1)), PCWSTR::null(), true, None, &mut reason);
                if r != 0 {
                    log(&format!("wlan: Auto-Join change failed: {r} (reason {reason})"));
                }
            }
            get_profile(w, &g, &name).and_then(|(x, _)| auto_of(&x))
        })
        .flatten();
        post(Res::Wlan(WlanRes::Profile { name, auto, editable: auto.is_some() }));
    });
}

/// Forget This Network -> `WlanRes::Forgot`.
pub fn forget(name: String) {
    NET.run(move || {
        let ok = with_wlan(|w| unsafe { w.iface().map(|g| WlanDeleteProfile(w.0, &g, &HSTRING::from(name.as_str()), None) == 0).unwrap_or(false) }).unwrap_or(false);
        if !ok {
            log(&format!("wlan: could not forget {name}"));
        }
        post(Res::Wlan(WlanRes::Forgot { ok }));
    });
}

// ---------------------------------------------------------------- details (Option-click)

fn phy_name(t: i32) -> &'static str {
    match t {
        4 => "802.11a",
        5 => "802.11b",
        6 => "802.11g",
        7 => "802.11n",
        8 => "802.11ac",
        9 => "802.11ad",
        10 => "802.11ax",
        11 => "802.11be",
        _ => "",
    }
}

fn ipv4(a: &windows::Win32::Networking::WinSock::SOCKET_ADDRESS) -> Option<String> {
    unsafe {
        let sa = a.lpSockaddr.as_ref()?;
        if sa.sa_family != AF_INET {
            return None;
        }
        let v = (*(a.lpSockaddr as *const SOCKADDR_IN)).sin_addr.S_un.S_addr;
        let b = v.to_ne_bytes();
        Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
    }
}

/// IPv4 address and router of the adapter with this GUID.
fn ip_router(g: &GUID) -> (String, String) {
    let want = format!("{g:?}").trim_matches(['{', '}']).to_ascii_lowercase();
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut size = 16 * 1024u32;
    for _ in 0..3 {
        // u64 storage keeps the list 8-byte aligned.
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let p = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        let r = unsafe { GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(p), &mut size) };
        if r == 111 {
            continue; // ERROR_BUFFER_OVERFLOW: `size` is the size needed now
        }
        if r != 0 {
            break;
        }
        let mut a = p as *const IP_ADAPTER_ADDRESSES_LH;
        unsafe {
            while let Some(ad) = a.as_ref() {
                let name = ad.AdapterName.to_string().unwrap_or_default().trim_matches(['{', '}']).to_ascii_lowercase();
                if name == want {
                    let ip = ad.FirstUnicastAddress.as_ref().and_then(|u| ipv4(&u.Address)).unwrap_or_default();
                    let gw = ad.FirstGatewayAddress.as_ref().and_then(|u| ipv4(&u.Address)).unwrap_or_default();
                    return (ip, gw);
                }
                a = ad.Next;
            }
        }
        break;
    }
    (String::new(), String::new())
}

/// The connected network's details -> `WlanRes::Details`.
pub fn details() {
    NET.run(|| {
        let d = with_wlan(|w| unsafe {
            let g = w.iface()?;
            let (mut size, mut data) = (0u32, std::ptr::null_mut());
            if WlanQueryInterface(w.0, &g, wlan_intf_opcode_current_connection, None, &mut size, &mut data, None) != 0 || data.is_null() {
                return None;
            }
            let a = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
            if a.isState != wlan_interface_state_connected {
                WlanFreeMemory(data);
                return None;
            }
            let assoc = &a.wlanAssociationAttributes;
            let sa = &a.wlanSecurityAttributes;
            let sec = Sec::from_scan(sa.dot11AuthAlgorithm.0, sa.dot11CipherAlgorithm.0, sa.bSecurityEnabled.as_bool());
            let security = match sec {
                Sec::Open => "None".to_string(),
                Sec::Owe => "Enhanced Open".to_string(),
                Sec::Wep => "WEP".to_string(),
                s if s.enterprise() => format!("{} Enterprise", s.name()),
                s => format!("{} Personal", s.name()),
            };
            let bssid = assoc.dot11Bssid.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
            let mut d = Details { security, bssid, tx_mbps: assoc.ulTxRate / 1000, phy: phy_name(assoc.dot11PhyType.0), ..Default::default() };
            // Everything read after this point is copied out first: `data` is freed here.
            let raw_ssid = assoc.dot11Ssid;
            let bssid_bytes = assoc.dot11Bssid;
            let secure = sa.bSecurityEnabled.as_bool();
            WlanFreeMemory(data);
            let (mut size, mut data) = (0u32, std::ptr::null_mut());
            if WlanQueryInterface(w.0, &g, wlan_intf_opcode_rssi, None, &mut size, &mut data, None) == 0 && !data.is_null() {
                d.rssi = Some(*(data as *const i32));
                WlanFreeMemory(data);
            }
            let (mut size, mut data) = (0u32, std::ptr::null_mut());
            let mut ch = 0u32;
            if WlanQueryInterface(w.0, &g, wlan_intf_opcode_channel_number, None, &mut size, &mut data, None) == 0 && !data.is_null() {
                ch = *(data as *const u32);
                WlanFreeMemory(data);
            }
            // The band from the BSS's centre frequency (channel numbers repeat across bands).
            let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
            let mut band = "";
            if WlanGetNetworkBssList(w.0, &g, Some(&raw_ssid), dot11_BSS_type_infrastructure, secure, None, &mut list) == 0 && !list.is_null() {
                let n = (*list).dwNumberOfItems as usize;
                let items = std::slice::from_raw_parts((*list).wlanBssEntries.as_ptr(), n);
                if let Some(e) = items.iter().find(|e| e.dot11Bssid == bssid_bytes) {
                    band = match e.ulChCenterFrequency / 1000 {
                        f if f >= 5925 => "6 GHz",
                        f if f >= 4900 => "5 GHz",
                        f if f > 0 => "2.4 GHz",
                        _ => "",
                    };
                }
                WlanFreeMemory(list as _);
            }
            if ch > 0 {
                d.channel = if band.is_empty() { ch.to_string() } else { format!("{ch} ({band})") };
            }
            let (ip, router) = ip_router(&g);
            d.ip = ip;
            d.router = router;
            Some(d)
        })
        .flatten();
        post(Res::Wlan(WlanRes::Details(d)));
    });
}
