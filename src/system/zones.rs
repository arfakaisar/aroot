//! World clock: cities and their time, from Windows' own time zone data (registry, kept current
//! by Windows Update). Nothing goes over the network.

use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
use windows::Win32::System::Time::{EnumDynamicTimeZoneInformation, SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION};

use super::reg;

/// A time zone of Windows'.
struct Zone {
    /// "Tokyo Standard Time": the same in every display language.
    key: String,
    info: DYNAMIC_TIME_ZONE_INFORMATION,
    /// The cities in Windows' own name for it: "(UTC+09:00) Osaka, Sapporo, Tokyo".
    cities: Vec<String>,
}

/// A city to pick: its name and its zone's key.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct City {
    pub name: String,
    pub zone: String,
}

/// Well-known cities Windows' names leave out or hide behind a region ("Eastern Time"): they
/// come first. Only those whose zone this Windows has are offered.
const CITIES: [(&str, &str); 92] = [
    ("Abu Dhabi", "Arabian Standard Time"),
    ("Amsterdam", "W. Europe Standard Time"),
    ("Anchorage", "Alaskan Standard Time"),
    ("Athens", "GTB Standard Time"),
    ("Atlanta", "Eastern Standard Time"),
    ("Auckland", "New Zealand Standard Time"),
    ("Bali", "Singapore Standard Time"),
    ("Bangkok", "SE Asia Standard Time"),
    ("Barcelona", "Romance Standard Time"),
    ("Beijing", "China Standard Time"),
    ("Berlin", "W. Europe Standard Time"),
    ("Bogotá", "SA Pacific Standard Time"),
    ("Boston", "Eastern Standard Time"),
    ("Brisbane", "E. Australia Standard Time"),
    ("Brussels", "Romance Standard Time"),
    ("Buenos Aires", "Argentina Standard Time"),
    ("Cairo", "Egypt Standard Time"),
    ("Cape Town", "South Africa Standard Time"),
    ("Chicago", "Central Standard Time"),
    ("Copenhagen", "Romance Standard Time"),
    ("Cupertino", "Pacific Standard Time"),
    ("Dallas", "Central Standard Time"),
    ("Delhi", "India Standard Time"),
    ("Denver", "Mountain Standard Time"),
    ("Dhaka", "Bangladesh Standard Time"),
    ("Dubai", "Arabian Standard Time"),
    ("Dublin", "GMT Standard Time"),
    ("Frankfurt", "W. Europe Standard Time"),
    ("Geneva", "W. Europe Standard Time"),
    ("Hanoi", "SE Asia Standard Time"),
    ("Helsinki", "FLE Standard Time"),
    ("Ho Chi Minh City", "SE Asia Standard Time"),
    ("Hong Kong", "China Standard Time"),
    ("Honolulu", "Hawaiian Standard Time"),
    ("Houston", "Central Standard Time"),
    ("Istanbul", "Turkey Standard Time"),
    ("Jakarta", "SE Asia Standard Time"),
    ("Jayapura", "Tokyo Standard Time"),
    ("Jerusalem", "Israel Standard Time"),
    ("Johannesburg", "South Africa Standard Time"),
    ("Karachi", "Pakistan Standard Time"),
    ("Kathmandu", "Nepal Standard Time"),
    ("Kolkata", "India Standard Time"),
    ("Kuala Lumpur", "Singapore Standard Time"),
    ("Kyiv", "FLE Standard Time"),
    ("Lagos", "W. Central Africa Standard Time"),
    ("Lima", "SA Pacific Standard Time"),
    ("Lisbon", "GMT Standard Time"),
    ("London", "GMT Standard Time"),
    ("Los Angeles", "Pacific Standard Time"),
    ("Madrid", "Romance Standard Time"),
    ("Makassar", "Singapore Standard Time"),
    ("Manila", "Singapore Standard Time"),
    ("Melbourne", "AUS Eastern Standard Time"),
    ("Mexico City", "Central Standard Time (Mexico)"),
    ("Miami", "Eastern Standard Time"),
    ("Milan", "W. Europe Standard Time"),
    ("Montréal", "Eastern Standard Time"),
    ("Moscow", "Russian Standard Time"),
    ("Mumbai", "India Standard Time"),
    ("Munich", "W. Europe Standard Time"),
    ("Nairobi", "E. Africa Standard Time"),
    ("New York", "Eastern Standard Time"),
    ("Oslo", "W. Europe Standard Time"),
    ("Paris", "Romance Standard Time"),
    ("Perth", "W. Australia Standard Time"),
    ("Philadelphia", "Eastern Standard Time"),
    ("Phoenix", "US Mountain Standard Time"),
    ("Prague", "Central Europe Standard Time"),
    ("Reykjavik", "Greenwich Standard Time"),
    ("Riyadh", "Arab Standard Time"),
    ("Rome", "W. Europe Standard Time"),
    ("San Francisco", "Pacific Standard Time"),
    ("Santiago", "Pacific SA Standard Time"),
    ("São Paulo", "E. South America Standard Time"),
    ("Seattle", "Pacific Standard Time"),
    ("Seoul", "Korea Standard Time"),
    ("Shanghai", "China Standard Time"),
    ("Singapore", "Singapore Standard Time"),
    ("Stockholm", "W. Europe Standard Time"),
    ("Sydney", "AUS Eastern Standard Time"),
    ("Taipei", "Taipei Standard Time"),
    ("Tehran", "Iran Standard Time"),
    ("Tokyo", "Tokyo Standard Time"),
    ("Toronto", "Eastern Standard Time"),
    ("Vancouver", "Pacific Standard Time"),
    ("Vienna", "W. Europe Standard Time"),
    ("Warsaw", "Central European Standard Time"),
    ("Washington, D.C.", "Eastern Standard Time"),
    ("Wellington", "New Zealand Standard Time"),
    ("Yangon", "Myanmar Standard Time"),
    ("Zurich", "W. Europe Standard Time"),
];

/// Windows' zones, read once (some 140 small registry keys).
fn zones() -> &'static [Zone] {
    static ZONES: OnceLock<Vec<Zone>> = OnceLock::new();
    ZONES.get_or_init(|| {
        let mut v = Vec::new();
        for i in 0..1000 {
            let mut info = DYNAMIC_TIME_ZONE_INFORMATION::default();
            if unsafe { EnumDynamicTimeZoneInformation(i, &mut info) } != 0 {
                break;
            }
            let key = crate::util::from_wide(&info.TimeZoneKeyName);
            let shown = reg::text(HKEY_LOCAL_MACHINE, &format!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{key}"), "Display").unwrap_or_default();
            v.push(Zone { cities: cities_of(&shown), key, info });
        }
        v
    })
}

/// "(UTC+07:00) Bangkok, Hanoi, Jakarta" -> its cities. A region ("Eastern Time (US & Canada)",
/// "Coordinated Universal Time-11") is none.
fn cities_of(shown: &str) -> Vec<String> {
    let names = shown.split_once(')').map(|x| x.1).unwrap_or("").trim();
    if names.contains(['(', '+', '/']) || names.contains("UTC") || names.contains("Time") {
        return Vec::new();
    }
    names.split(',').map(str::trim).filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_ascii_digit())).map(String::from).collect()
}

/// Lower case without the accents city names have, so "sao" finds São Paulo.
fn folded(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ã' | 'â' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'õ' | 'ô' | 'ö' | 'ø' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Every city there is, by name.
fn cities() -> Arc<Vec<City>> {
    static ALL: OnceLock<Arc<Vec<City>>> = OnceLock::new();
    ALL.get_or_init(|| {
        let z = zones();
        let mut v: Vec<City> = CITIES.iter().filter(|(_, k)| z.iter().any(|z| z.key == *k)).map(|(n, k)| City { name: n.to_string(), zone: k.to_string() }).collect();
        for (zone, name) in z.iter().flat_map(|z| z.cities.iter().map(move |c| (z, c))) {
            let f = folded(name);
            if !v.iter().any(|c| folded(&c.name) == f) {
                v.push(City { name: name.clone(), zone: zone.key.clone() });
            }
        }
        v.sort_by_key(|c| folded(&c.name));
        Arc::new(v)
    })
    .clone()
}

/// The cities whose name (or a word of it) starts with `q`, the whole name's matches first;
/// all of them for an empty one.
pub fn search(q: &str) -> Vec<City> {
    let q = folded(q.trim());
    let all = cities();
    let rank = |c: &City| {
        let n = folded(&c.name);
        if n.starts_with(&q) {
            Some(0)
        } else {
            n.split([' ', '-']).any(|w| w.starts_with(&q)).then_some(1)
        }
    };
    let mut v: Vec<(i32, City)> = all.iter().filter_map(|c| rank(c).map(|r| (r, c.clone()))).collect();
    v.sort_by_key(|x| x.0);
    v.into_iter().map(|x| x.1).collect()
}

/// The time in `zone` at `utc`; None = this Windows doesn't know the zone.
pub fn local(zone: &str, utc: &SYSTEMTIME) -> Option<SYSTEMTIME> {
    let z = zones().iter().find(|z| z.key.eq_ignore_ascii_case(zone))?;
    let mut t = SYSTEMTIME::default();
    unsafe { SystemTimeToTzSpecificLocalTimeEx(Some(&z.info), utc, &mut t) }.ok()?;
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: u16, m: u16, d: u16, h: u16) -> SYSTEMTIME {
        SYSTEMTIME { wYear: y, wMonth: m, wDay: d, wHour: h, ..Default::default() }
    }

    #[test]
    fn windows_names_are_split_into_cities() {
        assert_eq!(cities_of("(UTC+07:00) Bangkok, Hanoi, Jakarta"), ["Bangkok", "Hanoi", "Jakarta"]);
        assert!(cities_of("(UTC-05:00) Eastern Time (US & Canada)").is_empty());
        assert!(cities_of("(UTC-11:00) Coordinated Universal Time-11").is_empty());
        assert!(cities_of("").is_empty());
    }

    #[test]
    fn the_time_elsewhere_with_summer_time() {
        // Windows' own zone data on this PC.
        let t = |zone, utc: SYSTEMTIME| local(zone, &utc).map(|t| (t.wDay, t.wHour)).unwrap();
        assert_eq!(t("Tokyo Standard Time", at(2026, 12, 12, 18)), (13, 3));
        assert_eq!(t("Pacific Standard Time", at(2026, 12, 12, 18)), (12, 10));
        assert_eq!(t("Pacific Standard Time", at(2026, 7, 12, 18)), (12, 11));
        assert!(local("No Such Time", &at(2026, 1, 1, 0)).is_none());
    }

    #[test]
    fn cities_are_found_by_the_start_of_a_word() {
        let names = |q: &str| search(q).into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert_eq!(names("tok")[0], "Tokyo");
        assert_eq!(names("SAO")[0], "São Paulo");
        assert!(names("york").contains(&"New York".to_string()) && names("xqz").is_empty());
        // Every one of the table's zones exists on this Windows, and no name is there twice.
        let all = search("");
        for (n, k) in CITIES {
            assert!(all.iter().any(|c| c.name == n && c.zone == k), "{n}: {k}");
        }
        assert!((1..all.len()).all(|i| folded(&all[i].name) != folded(&all[i - 1].name)));
    }
}
