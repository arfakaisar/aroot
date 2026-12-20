//! The weather in the cities of the Weather widgets, from Open-Meteo (ADR-034: opt-in, no key).
//!
//! What goes out: a city's name once, when the user asks for it in a widget's options
//! (`search`), then its coordinates rounded to hundredths of a degree. Nothing at all without a
//! Weather widget that has a city.
//!
//! When: a place is asked for again at the earliest `FRESH_MS` after its last answer, and only
//! while a widget on screen shows it (`check` gets those places). One one-shot timer waits for
//! the next time; the clock it goes by counts sleep too, so after a resume old weather is asked
//! for at once. Errors wait longer and longer (`backoff`); the last weather stays. Each request
//! runs on a short-lived worker. Nothing is written to disk.

use std::cell::Cell;
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SetTimer};

use super::json::{self, Value};
use crate::config::{hundredths, round_place};
use crate::util::log;

/// A place: latitude and longitude in hundredths of a degree.
pub type At = (i32, i32);
/// Who is told: window, message, wParam.
pub type Target = (isize, u32, usize);

const MIN: u64 = 60_000;
/// Between two answers for one place.
const FRESH_MS: u64 = 30 * MIN;
/// After an error: this long, doubled each time, `BACKOFF_MAX` at most.
const BACKOFF: u64 = 5 * MIN;
const BACKOFF_MAX: u64 = 120 * MIN;
/// Places no widget has any more that are remembered (`keep`).
const GONE_MAX: usize = 16;
/// The network came back, or the user asks again: not sooner than this after the last try.
const RETRY_MS: u64 = MIN;
/// An answer is a few kilobytes.
const BODY_MAX: usize = 256 * 1024;

/// What the sky does (WMO weather codes, grouped as the symbols are).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Sky {
    Clear,
    Partly,
    Cloudy,
    Fog,
    Drizzle,
    Rain,
    Sleet,
    Snow,
    Thunder,
}

impl Sky {
    fn from_code(c: i64) -> Option<Sky> {
        Some(match c {
            0 | 1 => Sky::Clear,
            2 => Sky::Partly,
            3 => Sky::Cloudy,
            45 | 48 => Sky::Fog,
            51 | 53 | 55 => Sky::Drizzle,
            56 | 57 | 66 | 67 => Sky::Sleet,
            61 | 63 | 65 | 80 | 81 | 82 => Sky::Rain,
            71 | 73 | 75 | 77 | 85 | 86 => Sky::Snow,
            95 | 96 | 99 => Sky::Thunder,
            _ => return None,
        })
    }

    /// The word under the temperature.
    pub fn name(self, day: bool) -> &'static str {
        match self {
            Sky::Clear if day => "Sunny",
            Sky::Clear => "Clear",
            Sky::Partly => "Partly Cloudy",
            Sky::Cloudy => "Cloudy",
            Sky::Fog => "Fog",
            Sky::Drizzle => "Drizzle",
            Sky::Rain => "Rain",
            Sky::Sleet => "Freezing Rain",
            Sky::Snow => "Snow",
            Sky::Thunder => "Thunderstorms",
        }
    }
}

/// An hour of the forecast; temperatures are tenths of a degree Celsius everywhere.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Hour {
    /// Seconds since 1970 (UTC).
    pub time: i64,
    pub temp: i32,
    pub sky: Sky,
    pub day: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Day {
    /// Days since 1970 in the place's own time.
    pub date: i64,
    pub low: i32,
    pub high: i32,
    pub sky: Sky,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Forecast {
    pub temp: i32,
    pub sky: Sky,
    pub day: bool,
    /// The place's time against UTC, seconds.
    pub offset: i64,
    pub hours: Vec<Hour>,
    pub days: Vec<Day>,
}

/// A city the search found.
#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    pub name: String,
    /// "California, United States".
    pub region: String,
    pub at: At,
}

/// What a widget shows for its place.
#[derive(Clone, Default)]
pub struct Shown {
    pub forecast: Option<Arc<Forecast>>,
    /// Minutes since it came.
    pub age: u64,
    /// The last try brought nothing.
    pub failed: bool,
}

// ---------------------------------------------------------------- when

/// One place's state; times are `GetTickCount64`'s.
struct Entry {
    at: At,
    forecast: Option<Arc<Forecast>>,
    got: u64,
    tried: u64,
    /// Not before this.
    next: u64,
    errors: u32,
    /// A worker is asking.
    busy: bool,
}

static PLACES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static TARGET: Mutex<Option<Target>> = Mutex::new(None);

thread_local! {
    /// The timer waiting for the next request (the UI thread's).
    static TIMER: Cell<usize> = const { Cell::new(0) };
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Milliseconds since Windows started, sleep included.
fn tick() -> u64 {
    unsafe { GetTickCount64() }
}

/// Why there is no new weather.
enum Fault {
    /// Nothing was sent: a listed game runs. No error, so the waits don't grow.
    Game,
    Other(String),
}

impl From<String> for Fault {
    fn from(s: String) -> Fault {
        Fault::Other(s)
    }
}

/// How long to wait after the `n`th error in a row.
fn backoff(n: u32) -> u64 {
    (BACKOFF << n.saturating_sub(1).min(8)).min(BACKOFF_MAX)
}

/// How long until the first of `at` is due (0 = now); None = nothing to wait for.
fn wait(places: &[Entry], at: &[At], now: u64) -> Option<u64> {
    at.iter().filter_map(|a| places.iter().find(|e| e.at == *a)).filter(|e| !e.busy).map(|e| e.next.saturating_sub(now)).min()
}

/// The places on screen now (none: the timer stops). What is due is asked for; `to` hears of
/// each answer and of the timer's next turn: it calls this again.
pub fn check(at: &[At], to: Target) {
    *lock(&TARGET) = Some(to);
    let now = tick();
    let mut due = Vec::new();
    let next = {
        let mut p = lock(&PLACES);
        for a in at {
            if !p.iter().any(|e| e.at == *a) {
                p.push(Entry { at: *a, forecast: None, got: 0, tried: 0, next: now, errors: 0, busy: false });
            }
        }
        for e in p.iter_mut().filter(|e| !e.busy && e.next <= now && at.contains(&e.at)) {
            (e.busy, e.tried) = (true, now);
            due.push(e.at);
        }
        wait(&p, at, now)
    };
    for a in due {
        ask(a);
    }
    unsafe {
        let old = TIMER.replace(0);
        if old != 0 {
            let _ = KillTimer(None, old);
        }
        if let Some(ms) = next {
            TIMER.set(SetTimer(None, 0, (ms + 500).min(i32::MAX as u64) as u32, Some(on_timer)));
        }
    }
}

unsafe extern "system" fn on_timer(_: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(None, id);
    // (A turn that was already on its way when `check` set another timer changes nothing.)
    if TIMER.get() == id {
        TIMER.set(0);
        tell();
    }
}

fn tell() {
    if let Some((hwnd, msg, wp)) = *lock(&TARGET) {
        unsafe {
            let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(wp), LPARAM(0));
        }
    }
}

/// The places the widgets have now. Another one is remembered until it could be asked for again:
/// a widget that is removed and added, or goes to another city and back, doesn't ask sooner.
pub fn keep(at: &[At]) {
    prune(&mut lock(&PLACES), at, tick());
}

fn prune(p: &mut Vec<Entry>, at: &[At], now: u64) {
    p.retain(|e| at.contains(&e.at) || e.busy || e.next > now);
    while p.iter().filter(|e| !at.contains(&e.at)).count() > GONE_MAX {
        // The one due first.
        let first = (0..p.len()).filter(|&i| !p[i].busy && !at.contains(&p[i].at)).min_by_key(|&i| p[i].next);
        let Some(i) = first else { break };
        p.remove(i);
    }
}

/// The network came back: what failed is due again (the caller then calls `check`).
pub fn retry() {
    let now = tick();
    for e in lock(&PLACES).iter_mut().filter(|e| e.errors > 0) {
        e.next = e.next.min((e.tried + RETRY_MS).max(now));
    }
}

/// A failed request is waiting for another try.
pub fn failing() -> bool {
    lock(&PLACES).iter().any(|e| e.errors > 0)
}

pub fn shown(at: At) -> Shown {
    let now = tick();
    let p = lock(&PLACES);
    p.iter().find(|e| e.at == at).map(|e| Shown { forecast: e.forecast.clone(), age: now.saturating_sub(e.got) / MIN, failed: e.errors > 0 }).unwrap_or_default()
}

fn ask(at: At) {
    let started = std::thread::Builder::new().name("aroot-weather".into()).spawn(move || answer(at, fetch(at)));
    if let Err(e) = started {
        answer(at, Err(Fault::Other(format!("no thread ({e})"))));
    }
}

fn answer(at: At, r: Result<Forecast, Fault>) {
    let now = tick();
    if let Some(e) = lock(&PLACES).iter_mut().find(|e| e.at == at) {
        e.take(r, now);
    }
    tell();
}

impl Entry {
    fn take(&mut self, r: Result<Forecast, Fault>, now: u64) {
        let e = self;
        e.busy = false;
        match r {
            Ok(f) => {
                (e.forecast, e.got, e.errors) = (Some(Arc::new(f)), now, 0);
                e.next = now + FRESH_MS;
            }
            Err(Fault::Game) => e.next = now + BACKOFF,
            Err(Fault::Other(why)) => {
                e.errors += 1;
                e.next = now + backoff(e.errors);
                // The place itself stays out of the log.
                log(&format!("weather: {why}; again in {} min", backoff(e.errors) / MIN));
            }
        }
    }
}

// ---------------------------------------------------------------- Open-Meteo

const FORECAST_HOST: &str = "api.open-meteo.com";
const SEARCH_HOST: &str = "geocoding-api.open-meteo.com";

fn forecast_path(at: At) -> String {
    format!(
        "/v1/forecast?latitude={}&longitude={}&current=temperature_2m,weather_code,is_day&hourly=temperature_2m,weather_code,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min&forecast_days=7&forecast_hours=36&timezone=auto&timeformat=unixtime",
        hundredths(at.0),
        hundredths(at.1)
    )
}

fn search_path(name: &str) -> String {
    format!("/v1/search?name={}&count=8&language=en&format=json", super::quick::url_encode(name))
}

fn fetch(at: At) -> Result<Forecast, Fault> {
    let b = super::http::get(FORECAST_HOST, &forecast_path(at), BODY_MAX).map_err(|e| match e {
        super::http::Error::Game => Fault::Game,
        e => Fault::Other(e.to_string()),
    })?;
    let t = std::str::from_utf8(&b).map_err(|_| "not text".to_string())?;
    parse_forecast(t).ok_or_else(|| "an answer that makes no sense".to_string().into())
}

/// The cities called `name`, most likely first. Blocks: on a worker.
pub fn search(name: &str) -> Result<Vec<Place>, String> {
    let b = super::http::get(SEARCH_HOST, &search_path(name), BODY_MAX).map_err(|e| e.to_string())?;
    let t = std::str::from_utf8(&b).map_err(|_| "not text")?;
    parse_places(t).ok_or_else(|| "an answer that makes no sense".into())
}

/// Tenths of a degree; None = no temperature anyone has felt.
fn temp(v: &Value) -> Option<i32> {
    v.num().filter(|t| t.is_finite() && (-100.0..=70.0).contains(t)).map(|t| (t * 10.0).round() as i32)
}

/// The columns `names` of a block of the answer, all as long as its `time`.
fn columns<'a, const N: usize>(v: &'a Value, names: [&str; N]) -> Option<(Vec<i64>, [&'a [Value]; N])> {
    let time = v.get("time")?.arr()?.iter().map(|t| t.int()).collect::<Option<Vec<i64>>>()?;
    let mut out: [&[Value]; N] = [&[]; N];
    for (o, n) in out.iter_mut().zip(names) {
        *o = v.get(n)?.arr()?;
        if o.len() != time.len() {
            return None;
        }
    }
    Some((time, out))
}

/// All or nothing: an answer that is not what was asked for is an error. (An hour or a day
/// the service has no value for yet is `null`: the list ends before it.)
fn parse_forecast(t: &str) -> Option<Forecast> {
    let v = json::parse(t).ok()?;
    let offset = v.get("utc_offset_seconds")?.int().filter(|o| o.abs() <= 18 * 3600)?;
    let now = v.get("current")?;
    let (time, [temps, codes, days]) = columns(v.get("hourly")?, ["temperature_2m", "weather_code", "is_day"])?;
    let hours: Vec<Hour> = (0..time.len())
        .map_while(|i| Some(Hour { time: time[i], temp: temp(&temps[i])?, sky: Sky::from_code(codes[i].int()?)?, day: days[i].int()? != 0 }))
        .collect();
    let (time, [codes, highs, lows]) = columns(v.get("daily")?, ["weather_code", "temperature_2m_max", "temperature_2m_min"])?;
    let days: Vec<Day> = (0..time.len())
        // A day's time is its midnight there.
        .map_while(|i| Some(Day { date: (time[i] + offset).div_euclid(86400), low: temp(&lows[i])?, high: temp(&highs[i])?, sky: Sky::from_code(codes[i].int()?)? }))
        .collect();
    if hours.is_empty() || days.is_empty() || days.iter().any(|d| d.low > d.high) {
        return None;
    }
    Some(Forecast { temp: temp(now.get("temperature_2m")?)?, sky: Sky::from_code(now.get("weather_code")?.int()?)?, day: now.get("is_day")?.int()? != 0, offset, hours, days })
}

/// No `results` at all = no such city.
fn parse_places(t: &str) -> Option<Vec<Place>> {
    let v = json::parse(t).ok()?;
    v.obj()?;
    let Some(list) = v.get("results") else { return v.get("error").is_none().then(Vec::new) };
    let one = |p: &Value| -> Option<Place> {
        let text = |k: &str| p.get(k).and_then(|x| x.str()).map(|s| s.chars().filter(|c| !c.is_control()).take(80).collect::<String>()).filter(|s| !s.trim().is_empty());
        let name = text("name")?;
        let region = [text("admin1").filter(|a| *a != name), text("country")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        let at = round_place(p.get("latitude")?.num()?, p.get("longitude")?.num()?)?;
        Some(Place { name, region, at })
    };
    let mut out: Vec<Place> = Vec::new();
    for p in list.arr()?.iter().filter_map(one) {
        // The same town twice (as a town and as its district) is one.
        if !out.iter().any(|o| (&o.name, &o.region) == (&p.name, &p.region)) {
            out.push(p);
        }
    }
    Some(out)
}

/// `t` tenths of a degree Celsius as people read it: "7°".
pub fn degrees(t: i32, fahrenheit: bool) -> String {
    let c = t as f64 / 10.0;
    let v = (if fahrenheit { c * 9.0 / 5.0 + 32.0 } else { c }).round() as i32;
    format!("{v}°")
}

/// Windows' regional settings measure the U.S. way.
pub fn system_fahrenheit() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IMEASURE};
    let mut buf = [0u16; 4];
    let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_IMEASURE, Some(&mut buf)) };
    n > 0 && buf[0] == b'1' as u16
}

/// The region shows the hours as 0 to 23.
pub fn system_24h() -> bool {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_SSHORTTIME};
    let mut buf = [0u16; 80];
    let n = unsafe { GetLocaleInfoEx(windows::core::PCWSTR::null(), LOCALE_SSHORTTIME, Some(&mut buf)) };
    n > 0 && buf.contains(&(b'H' as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORECAST: &str = r#"{"latitude":37.312122,"longitude":-122.0445,"generationtime_ms":0.6,"utc_offset_seconds":-28800,"timezone":"America/Los_Angeles",
        "current":{"time":1797761700,"interval":900,"temperature_2m":7.5,"weather_code":3,"is_day":0},
        "hourly":{"time":[1797760800,1797764400,1797768000],"temperature_2m":[7.8,7.0,-6.8],"weather_code":[3,0,61],"is_day":[0,0,1]},
        "daily":{"time":[1797753600,1797840000],"weather_code":[61,81],"temperature_2m_max":[16.7,8.7],"temperature_2m_min":[6.0,-4.7]}}"#;

    #[test]
    fn a_forecast() {
        let f = parse_forecast(FORECAST).unwrap();
        assert_eq!((f.temp, f.sky, f.day, f.offset), (75, Sky::Cloudy, false, -28800));
        assert_eq!(f.hours.len(), 3);
        assert_eq!(f.hours[2], Hour { time: 1797768000, temp: -68, sky: Sky::Rain, day: true });
        // Midnight in Cupertino on Sunday, 20 December 2026.
        assert_eq!(f.days[0], Day { date: crate::features::today::days_from_civil(2026, 12, 20), low: 60, high: 167, sky: Sky::Rain });
        assert_eq!(f.days[1].date, f.days[0].date + 1);
    }

    #[test]
    fn a_wrong_forecast_is_an_error() {
        for (a, b) in [
            ("\"utc_offset_seconds\":-28800,", ""),
            ("\"utc_offset_seconds\":-28800,", "\"utc_offset_seconds\":999999,"),
            ("\"temperature_2m\":7.5", "\"temperature_2m\":\"7.5\""),
            ("\"temperature_2m\":7.5", "\"temperature_2m\":750"),
            ("\"weather_code\":3,", "\"weather_code\":1234,"),
            ("[7.8,7.0,-6.8]", "[7.8,7.0]"),
            ("[6.0,-4.7]", "[26.0,-4.7]"),
            ("[1797753600,1797840000]", "[\"2026-12-20\",\"2026-12-21\"]"),
            ("\"daily\"", "\"dayly\""),
            ("}}", "}"),
        ] {
            assert!(FORECAST.contains(a), "{a}");
            assert_eq!(parse_forecast(&FORECAST.replacen(a, b, 1)), None, "{a} -> {b}");
        }
        assert_eq!(parse_forecast(""), None);
        assert_eq!(parse_forecast(r#"{"error":true,"reason":"Latitude must be in range"}"#), None);
        // Nothing known yet for the last hour: the hours before it count.
        assert_eq!(parse_forecast(&FORECAST.replace("7.0,-6.8", "7.0,null")).unwrap().hours.len(), 2);
    }

    #[test]
    fn places_are_rounded_and_named() {
        let t = r#"{"results":[{"id":1,"name":"Cupertino","latitude":37.323,"longitude":-122.03218,"country":"United States","admin1":"California"},
            {"id":2,"name":"Cupertino","latitude":37.3,"longitude":-122.0,"country":"United States","admin1":"California"},
            {"id":3,"name":"Singapore","latitude":1.28967,"longitude":103.85007,"country":"Singapore"},
            {"id":4,"name":"Nowhere","latitude":137.0,"longitude":0.0}],"generationtime_ms":0.1}"#;
        let p = parse_places(t).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], Place { name: "Cupertino".into(), region: "California, United States".into(), at: (3732, -12203) });
        assert_eq!((p[1].region.as_str(), p[1].at), ("Singapore", (129, 10385)));
        assert_eq!(parse_places(r#"{"generationtime_ms":0.1}"#), Some(Vec::new()));
        assert_eq!(parse_places(r#"{"error":true,"reason":"x"}"#), None);
        assert_eq!(parse_places("[]"), None);
        assert_eq!(parse_places("<html>"), None);
    }

    #[test]
    fn only_the_name_then_rounded_coordinates_go_out() {
        assert_eq!(search_path("São Paulo & co"), "/v1/search?name=S%C3%A3o%20Paulo%20%26%20co&count=8&language=en&format=json");
        let p = forecast_path((3732, -5));
        assert!(p.starts_with("/v1/forecast?latitude=37.32&longitude=-0.05&current=") && !p.contains(' '), "{p}");
    }

    #[test]
    fn when_to_ask_again() {
        assert_eq!([1, 2, 3, 4, 5, 6, 40].map(|n| backoff(n) / MIN), [5, 10, 20, 40, 80, 120, 120]);
        let e = |at, next, busy| Entry { at, forecast: None, got: 0, tried: 0, next, errors: 0, busy };
        let p = [e((1, 1), 500, false), e((2, 2), 90, false), e((3, 3), 0, true)];
        // Only what is on screen counts, and what is not being asked for already.
        assert_eq!(wait(&p, &[(1, 1)], 100), Some(400));
        assert_eq!(wait(&p, &[(1, 1), (2, 2)], 100), Some(0));
        assert_eq!(wait(&p, &[(3, 3)], 100), None);
        assert_eq!(wait(&p, &[], 100), None);
    }

    #[test]
    fn a_game_is_no_error() {
        let mut e = Entry { at: (1, 1), forecast: None, got: 0, tried: 0, next: 0, errors: 0, busy: true };
        for k in 1..4 {
            e.take(Err(Fault::Game), k * MIN);
            assert_eq!((e.next, e.errors, e.busy), (k * MIN + BACKOFF, 0, false));
        }
        e.take(Err("no answer".to_string().into()), 0);
        e.take(Err("no answer".to_string().into()), 0);
        assert_eq!((e.next, e.errors), (backoff(2), 2));
        // What failed before the game keeps its count.
        e.take(Err(Fault::Game), 0);
        assert_eq!((e.next, e.errors), (BACKOFF, 2));
    }

    #[test]
    fn a_place_taken_off_and_put_back_waits_its_turn() {
        let e = |at, next, errors| Entry { at, forecast: None, got: 0, tried: 0, next, errors, busy: false };
        let mut p = vec![e((1, 1), 500, 0), e((2, 2), 700, 3), e((3, 3), 100, 0)];
        // Every widget goes: what could be asked for again is forgotten, the rest keeps its time
        // and how often it failed.
        prune(&mut p, &[], 100);
        assert_eq!(p.iter().map(|e| (e.at, e.next, e.errors)).collect::<Vec<_>>(), [((1, 1), 500, 0), ((2, 2), 700, 3)]);
        assert_eq!(wait(&p, &[(1, 1), (2, 2)], 100), Some(400));
        prune(&mut p, &[(1, 1)], 700);
        assert_eq!(p.iter().map(|e| e.at).collect::<Vec<_>>(), [(1, 1)]);
        // Not more than a few, the one due first goes; those on the desktop stay.
        let mut p: Vec<Entry> = (0..30).map(|k| e((k, 0), 1000 + k as u64, 0)).collect();
        prune(&mut p, &[(0, 0)], 100);
        assert_eq!((p.len(), p[0].at, p[1].at), (GONE_MAX + 1, (0, 0), (14, 0)));
        // Being asked for right now: its answer has to find it.
        p[1].busy = true;
        prune(&mut p, &[], 99999);
        assert_eq!(p.iter().map(|e| e.at).collect::<Vec<_>>(), [(14, 0)]);
    }

    #[test]
    fn degrees_both_ways() {
        assert_eq!((degrees(75, false), degrees(75, true)), ("8°".into(), "46°".into()));
        assert_eq!((degrees(-4, false), degrees(-400, true)), ("0°".into(), "-40°".into()));
    }
}
