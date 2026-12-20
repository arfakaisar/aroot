//! Which link carries the traffic to the internet: wired (Ethernet), Wi-Fi or something else
//! (VPN tunnel, mobile broadband). From the routing table only (`GetBestRoute2`): no packet is
//! sent. Read on network events (connectivity hint, interface, route and address changes) and
//! after a resume, never polled. The menu bar icon (`glyph`) also looks at which adapters have
//! a link at all (`up`): a joined Wi-Fi without internet is still Wi-Fi, as on macOS.

use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::NetworkManagement::Ndis::*;
use windows::Win32::Networking::WinSock::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    Other,
    Wired,
    Wireless,
}

/// The interface of the best route to the internet.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Link {
    pub kind: Kind,
    /// The adapter's name in Windows ("Ethernet").
    pub name: String,
    /// "1 Gbps", "100 Mbps".
    pub speed: String,
}

/// `NL_NETWORK_CONNECTIVITY_LEVEL_HINT`: what Windows last found out about the internet.
pub const LEVEL_UNKNOWN: i32 = 0;
pub const LEVEL_NONE: i32 = 1;
pub const LEVEL_LOCAL: i32 = 2;
pub const LEVEL_INTERNET: i32 = 3;
pub const LEVEL_CONSTRAINED: i32 = 4;

/// The connectivity hint as it is now. The change callback alone is not enough: it can stay
/// silent when the last link goes away (a pulled cable with Wi-Fi off, a resume somewhere else),
/// which left the menu bar on "connected" until the next network came up.
pub fn hint() -> i32 {
    unsafe {
        let mut h = NL_NETWORK_CONNECTIVITY_HINT::default();
        if GetNetworkConnectivityHint(&mut h).is_ok() {
            h.ConnectivityLevel.0
        } else {
            LEVEL_UNKNOWN
        }
    }
}

/// The level the menu bar shows: the routing table decides whether there is a link at all (it
/// changes the moment a cable is pulled or Wi-Fi drops), the hint only how far a link reaches.
pub fn level(link: bool, hint: i32) -> i32 {
    match (link, hint) {
        (false, _) => LEVEL_NONE,
        // A route over a connected adapter while the hint still says "none": the hint is late.
        (true, LEVEL_NONE) => LEVEL_LOCAL,
        (true, h) => h,
    }
}

/// The internet is reachable at this level (unknown counts: no hint yet, a route exists).
pub fn online(level: i32) -> bool {
    matches!(level, LEVEL_UNKNOWN | LEVEL_INTERNET | LEVEL_CONSTRAINED)
}

/// IF_TYPE_IEEE80211 and IF_TYPE_ETHERNET_CSMACD (ipifcons.h).
const IF_TYPE_WIFI: u32 = 71;
const IF_TYPE_ETHERNET: u32 = 6;

/// `InterfaceAndOperStatusFlags`: HardwareInterface and FilterInterface.
const HARDWARE: u8 = 1;
const FILTER: u8 = 2;

fn kind_of(row: &MIB_IF_ROW2) -> Kind {
    let medium = row.PhysicalMediumType;
    if row.Type == IF_TYPE_WIFI || medium == NdisPhysicalMediumNative802_11 || medium == NdisPhysicalMediumWirelessLan {
        Kind::Wireless
    } else if row.Type == IF_TYPE_ETHERNET && medium == NdisPhysicalMedium802_3 && row.InterfaceAndOperStatusFlags._bitfield & HARDWARE != 0 {
        // A real adapter (HardwareInterface), not a virtual switch or a VPN miniport.
        Kind::Wired
    } else {
        Kind::Other
    }
}

/// The adapter is up and has its medium (a cable in, a Wi-Fi network joined).
fn connected(row: &MIB_IF_ROW2) -> bool {
    row.OperStatus == IfOperStatusUp && row.MediaConnectState != MediaConnectStateDisconnected
}

/// Which kinds of physical link are up now, whatever carries the internet (one adapter table
/// read, on network events only).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Up {
    pub wifi: bool,
    pub wired: bool,
}

pub fn up() -> Up {
    let mut out = Up::default();
    unsafe {
        let mut t: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut t).is_err() || t.is_null() {
            return out;
        }
        let rows = std::slice::from_raw_parts((*t).Table.as_ptr(), (*t).NumEntries as usize);
        for row in rows {
            let flags = row.InterfaceAndOperStatusFlags._bitfield;
            // Adapters only: no filter layers, virtual Wi-Fi Direct adapters or tunnels.
            if flags & HARDWARE == 0 || flags & FILTER != 0 || row.MediaConnectState != MediaConnectStateConnected || !connected(row) {
                continue;
            }
            match kind_of(row) {
                Kind::Wireless => out.wifi = true,
                Kind::Wired => out.wired = true,
                Kind::Other => {}
            }
        }
        FreeMibTable(t as *const _);
    }
    out
}

/// What the menu bar's network icon shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Glyph {
    /// The Wi-Fi arcs lit: 1..=3 = how strong the joined network is, 0 = no link (all faded).
    Wifi(u8),
    /// Joined, but no internet: faded arcs behind an exclamation mark.
    WifiAlert,
    /// The Ethernet glyph; its dots lit with internet.
    Wired(bool),
}

impl Default for Glyph {
    fn default() -> Self {
        Glyph::Wifi(3)
    }
}

/// The icon from the link of the route to the internet (`route`: None = no route), the links
/// that are up and the level. The route's own link first; a tunnel or no route at all shows the
/// physical link under it (Wi-Fi before Ethernet, as the macOS menu bar's Wi-Fi item). `arcs` =
/// how strong the joined Wi-Fi is (`wifisignal::arcs`).
pub fn glyph(route: Option<Kind>, up: Up, level: i32, arcs: u8) -> Glyph {
    let internet = route.is_some() && online(level);
    let wifi = |arcs: u8| if internet { Glyph::Wifi(arcs) } else { Glyph::WifiAlert };
    match route {
        Some(Kind::Wired) => Glyph::Wired(internet),
        Some(Kind::Wireless) => wifi(arcs),
        _ if up.wifi => wifi(arcs),
        _ if up.wired => Glyph::Wired(internet),
        // Mobile broadband: no strength to show.
        Some(Kind::Other) => wifi(3),
        None => Glyph::Wifi(0),
    }
}

/// The interface the route to a public address uses (IPv4 first, then IPv6).
fn best_interface() -> Option<u32> {
    unsafe {
        let mut v4 = SOCKADDR_INET::default();
        v4.Ipv4.sin_family = AF_INET;
        v4.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([1, 1, 1, 1]);
        let mut v6 = SOCKADDR_INET::default();
        v6.Ipv6.sin6_family = AF_INET6;
        v6.Ipv6.sin6_addr.u.Byte = [0x26, 0x06, 0x47, 0, 0x47, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11];
        for dest in [v4, v6] {
            let mut route = MIB_IPFORWARD_ROW2::default();
            let mut src = SOCKADDR_INET::default();
            if GetBestRoute2(None, 0, None, &dest, 0, &mut route, &mut src).is_ok() {
                return Some(route.InterfaceIndex);
            }
        }
        None
    }
}

fn speed_text(bps: u64) -> String {
    match bps {
        0 | u64::MAX => String::new(),
        b if b >= 1_000_000_000 && b % 1_000_000_000 == 0 => format!("{} Gbps", b / 1_000_000_000),
        b if b >= 1_000_000_000 => format!("{:.1} Gbps", b as f64 / 1e9),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

/// The link to the internet now, or None without a route (offline).
pub fn current() -> Option<Link> {
    let idx = best_interface()?;
    unsafe {
        let mut row = MIB_IF_ROW2 { InterfaceIndex: idx, ..Default::default() };
        if GetIfEntry2(&mut row).is_err() {
            return None;
        }
        // A route can outlive its link for a moment (static addresses keep theirs): an adapter
        // that is down or has no carrier reaches nothing.
        if !connected(&row) {
            return None;
        }
        let kind = kind_of(&row);
        let n = row.Alias.iter().position(|&c| c == 0).unwrap_or(row.Alias.len());
        Some(Link { kind, name: String::from_utf16_lossy(&row.Alias[..n]), speed: speed_text(row.ReceiveLinkSpeed) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speeds() {
        assert_eq!(speed_text(1_000_000_000), "1 Gbps");
        assert_eq!(speed_text(2_500_000_000), "2.5 Gbps");
        assert_eq!(speed_text(100_000_000), "100 Mbps");
        assert_eq!(speed_text(0), "");
    }

    #[test]
    fn icon_follows_the_link() {
        let none = Up::default();
        let wifi = Up { wifi: true, wired: false };
        let wired = Up { wifi: false, wired: true };
        // Over Wi-Fi: lit with internet, the "no internet" look without.
        assert_eq!(glyph(Some(Kind::Wireless), wifi, LEVEL_INTERNET, 3), Glyph::Wifi(3));
        assert_eq!(glyph(Some(Kind::Wireless), wifi, LEVEL_LOCAL, 3), Glyph::WifiAlert);
        // The arcs are the strength; without internet the mark says so, however strong it is.
        assert_eq!(glyph(Some(Kind::Wireless), wifi, LEVEL_INTERNET, 1), Glyph::Wifi(1));
        assert_eq!(glyph(Some(Kind::Other), wifi, LEVEL_INTERNET, 2), Glyph::Wifi(2));
        assert_eq!(glyph(Some(Kind::Other), none, LEVEL_INTERNET, 1), Glyph::Wifi(3));
        // Joined, but no route at all (no gateway): still Wi-Fi, not off.
        assert_eq!(glyph(None, wifi, LEVEL_NONE, 3), Glyph::WifiAlert);
        // A cable: the Ethernet glyph, also under a VPN tunnel.
        assert_eq!(glyph(Some(Kind::Wired), wifi, LEVEL_INTERNET, 3), Glyph::Wired(true));
        assert_eq!(glyph(Some(Kind::Other), wired, LEVEL_INTERNET, 3), Glyph::Wired(true));
        assert_eq!(glyph(None, wired, LEVEL_NONE, 3), Glyph::Wired(false));
        // A tunnel over Wi-Fi: Wi-Fi.
        assert_eq!(glyph(Some(Kind::Other), wifi, LEVEL_INTERNET, 3), Glyph::Wifi(3));
        // Nothing: off.
        assert_eq!(glyph(None, none, LEVEL_NONE, 3), Glyph::Wifi(0));
        assert_eq!(glyph(None, none, LEVEL_INTERNET, 3), Glyph::Wifi(0));
    }

    #[test]
    fn levels() {
        // No link: offline, whatever the (stale) hint says.
        assert_eq!(level(false, LEVEL_INTERNET), LEVEL_NONE);
        assert_eq!(level(false, LEVEL_UNKNOWN), LEVEL_NONE);
        assert!(!online(level(false, LEVEL_INTERNET)));
        // A link: the hint decides; a late "none" reads as local only.
        assert_eq!(level(true, LEVEL_INTERNET), LEVEL_INTERNET);
        assert_eq!(level(true, LEVEL_NONE), LEVEL_LOCAL);
        assert!(online(level(true, LEVEL_UNKNOWN)));
        assert!(online(level(true, LEVEL_CONSTRAINED)));
        assert!(!online(level(true, LEVEL_LOCAL)));
    }
}
