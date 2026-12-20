//! A desktop widget's own options (right-click > Edit Widget…): the clock's city, the place of
//! the weather, which dates a calendar shows, the note with the tasks. In config.ini they follow
//! the widget's size: `widget=clock,0,0,1,small,zone=Tokyo Standard Time|city=Tokyo`.

use super::DeskKind;

/// Degrees for a weather widget.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum TempUnit {
    /// As Windows' regional settings measure.
    #[default]
    Auto,
    Celsius,
    Fahrenheit,
}

impl TempUnit {
    pub const ALL: [TempUnit; 3] = [TempUnit::Auto, TempUnit::Celsius, TempUnit::Fahrenheit];

    fn key(self) -> &'static str {
        match self {
            TempUnit::Auto => "auto",
            TempUnit::Celsius => "c",
            TempUnit::Fahrenheit => "f",
        }
    }
}

/// What can be chosen for one widget; an empty field = the usual (this PC's time, every date,
/// nothing picked yet). A kind reads and writes only its own fields.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct DeskOpt {
    /// Clock: the time zone, by Windows' name for it ("Tokyo Standard Time").
    pub zone: String,
    /// Clock, Weather: the city's name.
    pub city: String,
    /// Weather: latitude and longitude in hundredths of a degree (about a kilometre: nothing
    /// finer is ever kept or sent).
    pub at: Option<(i32, i32)>,
    pub unit: TempUnit,
    /// Calendar, Month: only the dates under this heading of the dates note.
    pub list: String,
    /// Reminders: the Markdown note.
    pub file: String,
}

/// Between two options (it can't be part of a Windows path or of a heading).
const SEP: char = '|';
/// Longest value kept (a long path is 32767 characters in theory, a note's is not).
const VALUE_MAX: usize = 1024;

impl DeskOpt {
    /// The options of `v` that a widget of `kind` doesn't have (a newer version's, a typo).
    pub(super) fn unknown(kind: DeskKind, v: &str) -> Vec<&str> {
        let own: &[&str] = match kind {
            DeskKind::Clock => &["zone", "city"],
            DeskKind::Weather => &["city", "at", "unit"],
            DeskKind::Calendar | DeskKind::Month => &["list"],
            DeskKind::Reminders => &["file"],
            DeskKind::Batteries | DeskKind::NowPlaying => &[],
        };
        v.split(SEP).map(str::trim).filter(|p| !p.is_empty() && !own.iter().any(|k| p.split_once('=').is_some_and(|(n, _)| n.trim().eq_ignore_ascii_case(k)))).collect()
    }

    pub(super) fn parse(kind: DeskKind, v: &str) -> DeskOpt {
        let mut o = DeskOpt::default();
        for part in v.split(SEP) {
            let Some((k, v)) = part.split_once('=') else { continue };
            let v = v.trim();
            let text = || v.chars().take(VALUE_MAX).collect::<String>();
            match (kind, k.trim().to_ascii_lowercase().as_str()) {
                (DeskKind::Clock, "zone") => o.zone = text(),
                (DeskKind::Clock | DeskKind::Weather, "city") => o.city = text(),
                (DeskKind::Weather, "at") => o.at = place(v),
                (DeskKind::Weather, "unit") => o.unit = TempUnit::ALL.into_iter().find(|u| u.key().eq_ignore_ascii_case(v)).unwrap_or_default(),
                (DeskKind::Calendar | DeskKind::Month, "list") => o.list = text(),
                (DeskKind::Reminders, "file") => o.file = text(),
                _ => {}
            }
        }
        // Half a choice is none: a city without its zone or its place says nothing.
        if (kind == DeskKind::Clock && o.zone.is_empty()) || (kind == DeskKind::Weather && o.at.is_none()) {
            o.city.clear();
        }
        o
    }

    /// What `parse` reads back (empty = nothing chosen).
    pub(super) fn render(&self, kind: DeskKind) -> String {
        let clean = |s: &str| s.chars().filter(|c| *c != SEP && !c.is_control()).collect::<String>();
        let mut v: Vec<String> = Vec::new();
        let mut put = |k: &str, t: &str| {
            let t = clean(t);
            if !t.trim().is_empty() {
                v.push(format!("{k}={}", t.trim()));
            }
        };
        match kind {
            DeskKind::Clock => {
                put("zone", &self.zone);
                put("city", &self.city);
            }
            DeskKind::Weather => {
                if let Some((lat, lon)) = self.at {
                    put("city", &self.city);
                    put("at", &format!("{},{}", hundredths(lat), hundredths(lon)));
                }
                if self.unit != TempUnit::Auto {
                    put("unit", self.unit.key());
                }
            }
            DeskKind::Calendar | DeskKind::Month => put("list", &self.list),
            DeskKind::Reminders => put("file", &self.file),
            DeskKind::Batteries | DeskKind::NowPlaying => {}
        }
        v.join(&SEP.to_string())
    }
}

/// -12203 -> "-122.03".
pub fn hundredths(v: i32) -> String {
    format!("{}{}.{:02}", if v < 0 { "-" } else { "" }, v.abs() / 100, v.abs() % 100)
}

/// "37.32,-122.03" -> hundredths of a degree; None = not a place on Earth.
fn place(v: &str) -> Option<(i32, i32)> {
    let (a, b) = v.split_once(',')?;
    round_place(a.trim().parse().ok()?, b.trim().parse().ok()?)
}

/// Degrees rounded to hundredths; None = not a place on Earth.
pub fn round_place(lat: f64, lon: f64) -> Option<(i32, i32)> {
    let ok = lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0;
    ok.then(|| ((lat * 100.0).round() as i32, (lon * 100.0).round() as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_round_trip() {
        let cases = [
            (DeskKind::Clock, DeskOpt { zone: "Tokyo Standard Time".into(), city: "Tokyo".into(), ..Default::default() }),
            (DeskKind::Weather, DeskOpt { city: "Cupertino".into(), at: Some((3732, -12203)), unit: TempUnit::Fahrenheit, ..Default::default() }),
            (DeskKind::Weather, DeskOpt { city: "Null Island".into(), at: Some((0, -5)), ..Default::default() }),
            (DeskKind::Weather, DeskOpt { unit: TempUnit::Celsius, ..Default::default() }),
            (DeskKind::Calendar, DeskOpt { list: "Dates, 2026 = all".into(), ..Default::default() }),
            (DeskKind::Reminders, DeskOpt { file: r"C:\Notes, mine\To do=1.md".into(), ..Default::default() }),
            (DeskKind::Batteries, DeskOpt::default()),
        ];
        for (k, o) in cases {
            assert_eq!(DeskOpt::parse(k, &o.render(k)), o, "{}", o.render(k));
        }
    }

    #[test]
    fn nonsense_is_nothing() {
        let none = DeskOpt::default();
        assert_eq!(DeskOpt::parse(DeskKind::Weather, "city=Nowhere|at=91,0"), none);
        assert_eq!(DeskOpt::parse(DeskKind::Weather, "at=NaN,1|unit=kelvin"), none);
        assert_eq!(DeskOpt::parse(DeskKind::Clock, "city=Tokyo"), none);
        assert_eq!(DeskOpt::parse(DeskKind::Batteries, "zone=x|city=y|file=z"), none);
        // A separator or a line break in a value can't start another option or line.
        let o = DeskOpt { list: "a|unit=c\r\nwidget=clock".into(), ..Default::default() };
        assert_eq!(o.render(DeskKind::Month), "list=aunit=cwidget=clock");
        assert_eq!((hundredths(-5), hundredths(3700)), ("-0.05".to_string(), "37.00".to_string()));
    }
}
