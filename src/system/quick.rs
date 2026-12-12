//! Spotlight's instant answers, computed from the typed text alone (no I/O, unit-tested):
//! the calculator (functions, constants, %, "15% of 200", 0xFF / 0b101 / 0o17, "255 in hex"),
//! offline unit conversion ("5 km to mi", "100 f in c", "2 gb to mb"), and developer helpers
//! (UUIDs, md5 / sha1 / sha256, base64, URL encoding, Unix timestamps).

// ---------------------------------------------------------------- number formatting

/// A result for people: up to 12 significant digits, no trailing zeros; `group` adds
/// thousands separators (the copied value has none).
pub fn format_number(v: f64, group: bool) -> String {
    format_sig(v, 12, group)
}

/// `v` with at most `sig` significant digits.
pub fn format_sig(v: f64, sig: i32, group: bool) -> String {
    if v == 0.0 || !v.is_finite() {
        return if v.is_finite() { "0".into() } else { v.to_string() };
    }
    let a = v.abs();
    if !(1e-9..1e15).contains(&a) {
        let s = format!("{v:.*e}", (sig - 1).max(0) as usize);
        let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
        let m = if m.contains('.') { m.trim_end_matches('0').trim_end_matches('.') } else { m };
        return format!("{m}e{e}");
    }
    let decimals = (sig - 1 - a.log10().floor() as i32).clamp(0, 12) as usize;
    let mut s = format!("{v:.decimals$}");
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if s == "-0" {
        s = "0".into();
    }
    if group {
        group_thousands(&s)
    } else {
        s
    }
}

fn group_thousands(s: &str) -> String {
    let (sign, rest) = match s.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", s),
    };
    let (int, frac) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let mut g = String::new();
    for (k, ch) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            g.push(',');
        }
        g.push(ch);
    }
    match frac {
        Some(f) => format!("{sign}{g}.{f}"),
        None => format!("{sign}{g}"),
    }
}

// ---------------------------------------------------------------- calculator

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Op(char),
    LParen,
    RParen,
    Comma,
    Word(String),
}

fn tokenize(s: &str) -> Option<(Vec<Tok>, bool)> {
    let cs: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    // A 0x / 0b / 0o literal was typed (then a bare number is still worth converting).
    let mut based = false;
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '0' && i + 1 < cs.len() && matches!(cs[i + 1], 'x' | 'X' | 'b' | 'B' | 'o' | 'O') {
            let radix = match cs[i + 1].to_ascii_lowercase() {
                'x' => 16,
                'b' => 2,
                _ => 8,
            };
            let st = i + 2;
            let mut j = st;
            while j < cs.len() && (cs[j].is_digit(radix) || cs[j] == '_') {
                j += 1;
            }
            if j > st && !(j < cs.len() && cs[j].is_alphanumeric()) {
                let digits: String = cs[st..j].iter().filter(|c| **c != '_').collect();
                out.push(Tok::Num(u64::from_str_radix(&digits, radix).ok()? as f64));
                based = true;
                i = j;
                continue;
            }
        }
        if c.is_ascii_digit() || (c == '.' && cs.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let st = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') {
                i += 1;
            }
            // Scientific notation: 1e3, 2.5E-4.
            if i + 1 < cs.len() && matches!(cs[i], 'e' | 'E') && (cs[i + 1].is_ascii_digit() || (matches!(cs[i + 1], '+' | '-') && cs.get(i + 2).is_some_and(|d| d.is_ascii_digit()))) {
                i += 2;
                while i < cs.len() && cs[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let t: String = cs[st..i].iter().collect();
            out.push(Tok::Num(t.parse().ok()?));
            continue;
        }
        if c.is_alphabetic() || c == 'π' || c == '√' || c == 'τ' {
            let st = i;
            if c == '√' {
                i += 1;
            } else {
                while i < cs.len() && (cs[i].is_alphanumeric() || cs[i] == 'π') {
                    i += 1;
                }
            }
            out.push(Tok::Word(cs[st..i].iter().collect::<String>().to_lowercase()));
            continue;
        }
        out.push(match c {
            '+' => Tok::Op('+'),
            '-' | '−' | '–' => Tok::Op('-'),
            '*' | '×' | '·' | '∙' => Tok::Op('*'),
            '/' | '÷' | ':' => Tok::Op('/'),
            '^' => Tok::Op('^'),
            '%' => Tok::Op('%'),
            '!' => Tok::Op('!'),
            '°' => Tok::Op('°'),
            '(' | '[' => Tok::LParen,
            ')' | ']' => Tok::RParen,
            ',' | ';' => Tok::Comma,
            _ => return None,
        });
        i += 1;
    }
    Some((out, based))
}

fn constant(w: &str) -> Option<f64> {
    Some(match w {
        "pi" | "π" => std::f64::consts::PI,
        "tau" | "τ" => std::f64::consts::TAU,
        "e" => std::f64::consts::E,
        "phi" => std::f64::consts::GOLDEN_RATIO,
        _ => return None,
    })
}

fn is_func(w: &str) -> bool {
    matches!(
        w,
        "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "arcsin" | "arccos" | "arctan" | "sinh" | "cosh" | "tanh" | "sqrt" | "√" | "cbrt" | "abs" | "round" | "floor"
            | "ceil" | "log" | "ln" | "lg" | "log2" | "exp" | "min" | "max" | "pow" | "sign" | "sgn" | "root" | "logn" | "fact"
    )
}

fn factorial(n: f64) -> Option<f64> {
    if n < 0.0 || n.fract() != 0.0 || n > 170.0 {
        return None;
    }
    Some((1..=n as u64).fold(1.0, |a, k| a * k as f64))
}

fn apply(f: &str, a: &[f64]) -> Option<f64> {
    let one = |g: fn(f64) -> f64| (a.len() == 1).then(|| g(a[0]));
    match f {
        "sin" => one(f64::sin),
        "cos" => one(f64::cos),
        "tan" => one(f64::tan),
        "asin" | "arcsin" => one(f64::asin),
        "acos" | "arccos" => one(f64::acos),
        "atan" | "arctan" => one(f64::atan),
        "sinh" => one(f64::sinh),
        "cosh" => one(f64::cosh),
        "tanh" => one(f64::tanh),
        "sqrt" | "√" => one(f64::sqrt),
        "cbrt" => one(f64::cbrt),
        "abs" => one(f64::abs),
        "round" => one(f64::round),
        "floor" => one(f64::floor),
        "ceil" => one(f64::ceil),
        "ln" => one(f64::ln),
        "lg" => one(f64::log10),
        "log2" => one(f64::log2),
        "exp" => one(f64::exp),
        "sign" | "sgn" => one(|x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }),
        "fact" => (a.len() == 1).then(|| factorial(a[0])).flatten(),
        "log" => match a {
            [x] => Some(x.log10()),
            [x, b] => Some(x.ln() / b.ln()),
            _ => None,
        },
        "logn" => (a.len() == 2).then(|| a[0].ln() / a[1].ln()),
        "pow" => (a.len() == 2).then(|| a[0].powf(a[1])),
        "root" => (a.len() == 2).then(|| a[0].powf(1.0 / a[1])),
        "min" => (!a.is_empty()).then(|| a.iter().cloned().fold(f64::INFINITY, f64::min)),
        "max" => (!a.is_empty()).then(|| a.iter().cloned().fold(f64::NEG_INFINITY, f64::max)),
        _ => None,
    }
}

/// Deepest nesting the parser follows (each "(", sign or function adds a level or two): a
/// pasted wall of "((((" can't overflow the worker's stack.
const MAX_DEPTH: u32 = 128;

struct Parser {
    t: Vec<Tok>,
    i: usize,
    /// Something was computed (an operator or a function): a bare number is no calculation.
    ops: bool,
    /// Current recursion depth (`unary` and `primary`, the two places recursion passes).
    depth: u32,
}

impl Parser {
    /// Run one recursive step, unless the nesting is too deep (then no answer).
    fn nested(&mut self, f: fn(&mut Parser) -> Option<f64>) -> Option<f64> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let v = f(self);
        self.depth -= 1;
        v
    }
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn word_is(&self, k: usize, w: &str) -> bool {
        matches!(self.t.get(self.i + k), Some(Tok::Word(x)) if x == w)
    }
    /// Does the next token start a value (for implicit multiplication and `a % b`)?
    fn starts_value(&self) -> bool {
        match self.peek() {
            Some(Tok::Num(_)) | Some(Tok::LParen) => true,
            Some(Tok::Word(w)) => constant(w).is_some() || is_func(w),
            _ => false,
        }
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        while let Some(Tok::Op(c @ ('+' | '-'))) = self.peek().cloned() {
            self.i += 1;
            self.ops = true;
            let r = self.term()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek().cloned() {
                Some(Tok::Op(c @ ('*' | '/' | '%'))) => {
                    self.i += 1;
                    self.ops = true;
                    let r = self.unary()?;
                    v = match c {
                        '*' => v * r,
                        '/' => v / r,
                        _ => v % r,
                    };
                }
                // Implicit multiplication: 2(3+4), 2pi, (1+2)(3+4).
                _ if self.starts_value() => {
                    self.ops = true;
                    v *= self.unary()?;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn unary(&mut self) -> Option<f64> {
        self.nested(Parser::unary_step)
    }
    fn unary_step(&mut self) -> Option<f64> {
        match self.peek() {
            Some(Tok::Op('-')) => {
                self.i += 1;
                Some(-self.unary()?)
            }
            Some(Tok::Op('+')) => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }
    fn power(&mut self) -> Option<f64> {
        let b = self.postfix()?;
        if let Some(Tok::Op('^')) = self.peek() {
            self.i += 1;
            self.ops = true;
            let e = self.unary()?;
            return Some(b.powf(e));
        }
        Some(b)
    }
    fn postfix(&mut self) -> Option<f64> {
        let mut v = self.primary()?;
        loop {
            match self.peek() {
                Some(Tok::Op('!')) => {
                    self.i += 1;
                    self.ops = true;
                    v = factorial(v)?;
                }
                Some(Tok::Op('°')) => {
                    self.i += 1;
                    v = v.to_radians();
                }
                Some(Tok::Op('%')) => {
                    // "15% of 200"
                    if self.word_is(1, "of") {
                        self.i += 2;
                        self.ops = true;
                        let of = self.unary()?;
                        v = v / 100.0 * of;
                        continue;
                    }
                    // "a % b" is the remainder (handled by `term`); a trailing % is percent.
                    let save = self.i;
                    self.i += 1;
                    if self.starts_value() {
                        self.i = save;
                        break;
                    }
                    self.ops = true;
                    v /= 100.0;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn primary(&mut self) -> Option<f64> {
        self.nested(Parser::primary_step)
    }
    fn primary_step(&mut self) -> Option<f64> {
        let t = self.peek()?.clone();
        self.i += 1;
        match t {
            Tok::Num(n) => Some(n),
            Tok::LParen => {
                let v = self.expr()?;
                // A missing ")" at the end is forgiven (typing in progress).
                if let Some(Tok::RParen) = self.peek() {
                    self.i += 1;
                }
                Some(v)
            }
            Tok::Word(w) => {
                if let Some(c) = constant(&w) {
                    return Some(c);
                }
                if !is_func(&w) {
                    return None;
                }
                self.ops = true;
                if let Some(Tok::LParen) = self.peek() {
                    self.i += 1;
                    let mut args = vec![self.expr()?];
                    while let Some(Tok::Comma) = self.peek() {
                        self.i += 1;
                        args.push(self.expr()?);
                    }
                    if let Some(Tok::RParen) = self.peek() {
                        self.i += 1;
                    }
                    apply(&w, &args)
                } else {
                    // "sqrt 2", "√16"
                    let a = self.postfix()?;
                    apply(&w, &[a])
                }
            }
            _ => None,
        }
    }
}

/// A calculation result.
#[derive(Clone, Debug, PartialEq)]
pub struct Calc {
    pub value: f64,
    /// What the row shows ("1,234.5", "0xFF").
    pub shown: String,
    /// What Return copies ("1234.5", "0xFF").
    pub copy: String,
}

fn in_base(v: f64, base: &str) -> Option<(String, String)> {
    if v.fract() != 0.0 || v.abs() > 9.007e15 {
        return None;
    }
    let n = v as i64;
    let (sign, a) = if n < 0 { ("-", n.unsigned_abs()) } else { ("", n as u64) };
    let s = match base {
        "hex" | "hexadecimal" => format!("{sign}0x{a:X}"),
        "bin" | "binary" => format!("{sign}0b{a:b}"),
        "oct" | "octal" => format!("{sign}0o{a:o}"),
        "dec" | "decimal" => format!("{sign}{a}"),
        _ => return None,
    };
    Some((s.clone(), s))
}

/// Evaluate arithmetic. None when `q` isn't a calculation (a bare number is not one, unless it
/// is a 0x / 0b / 0o literal or asks for a base: "255 in hex").
pub fn calc(q: &str) -> Option<Calc> {
    let mut s = q.trim().trim_end_matches('=').trim().to_string();
    if s.is_empty() {
        return None;
    }
    // "… in hex" / "… to bin"
    let mut base = None;
    {
        // ASCII lowering keeps every byte position, so `p` is valid in `s` too (`to_lowercase`
        // changes the length of K, Ω, Å and would truncate inside a character).
        let l = s.to_ascii_lowercase();
        for kw in [" in ", " to ", " as "] {
            if let Some(p) = l.rfind(kw) {
                let tail = l[p + kw.len()..].trim().to_string();
                if in_base(1.0, &tail).is_some() {
                    base = Some(tail);
                    s.truncate(p);
                    break;
                }
            }
        }
    }
    let (toks, based) = tokenize(&s)?;
    if toks.is_empty() {
        return None;
    }
    let mut p = Parser { t: toks, i: 0, ops: false, depth: 0 };
    let v = p.expr()?;
    if p.i != p.t.len() || !v.is_finite() || !(p.ops || based || base.is_some()) {
        return None;
    }
    if let Some(b) = base {
        let (shown, copy) = in_base(v, &b)?;
        return Some(Calc { value: v, shown, copy });
    }
    Some(Calc { value: v, shown: format_number(v, true), copy: format_number(v, false) })
}

// ---------------------------------------------------------------- units

#[derive(Clone, Copy, PartialEq, Debug)]
enum Dim {
    Length,
    Mass,
    Temp,
    Volume,
    Area,
    Speed,
    Data,
    Time,
}

/// (names, dimension, factor to the base unit). Temperatures are converted specially.
const UNITS: &[(&[&str], Dim, f64)] = &[
    (&["nm", "nanometer", "nanometers"], Dim::Length, 1e-9),
    (&["um", "µm", "micrometer", "micrometers", "micron"], Dim::Length, 1e-6),
    (&["mm", "millimeter", "millimeters", "millimetre"], Dim::Length, 0.001),
    (&["cm", "centimeter", "centimeters", "centimetre"], Dim::Length, 0.01),
    (&["m", "meter", "meters", "metre", "metres"], Dim::Length, 1.0),
    (&["km", "kilometer", "kilometers", "kilometre", "kilometres"], Dim::Length, 1000.0),
    (&["in", "inch", "inches", "\""], Dim::Length, 0.0254),
    (&["ft", "foot", "feet", "'"], Dim::Length, 0.3048),
    (&["yd", "yard", "yards"], Dim::Length, 0.9144),
    (&["mi", "mile", "miles"], Dim::Length, 1609.344),
    (&["nmi", "nautical mile", "nautical miles"], Dim::Length, 1852.0),
    (&["mg", "milligram", "milligrams"], Dim::Mass, 1e-6),
    (&["g", "gram", "grams", "gr"], Dim::Mass, 0.001),
    (&["kg", "kilogram", "kilograms", "kilo", "kilos"], Dim::Mass, 1.0),
    (&["t", "tonne", "tonnes", "ton", "tons"], Dim::Mass, 1000.0),
    (&["oz", "ounce", "ounces"], Dim::Mass, 0.028_349_523_125),
    (&["lb", "lbs", "pound", "pounds"], Dim::Mass, 0.453_592_37),
    (&["st", "stone", "stones"], Dim::Mass, 6.350_293_18),
    (&["c", "°c", "celsius", "degc"], Dim::Temp, 0.0),
    (&["f", "°f", "fahrenheit", "degf"], Dim::Temp, 1.0),
    (&["k", "kelvin"], Dim::Temp, 2.0),
    (&["ml", "milliliter", "milliliters", "millilitre", "cc", "cm3"], Dim::Volume, 0.001),
    (&["cl", "centiliter", "centiliters"], Dim::Volume, 0.01),
    (&["dl", "deciliter", "deciliters"], Dim::Volume, 0.1),
    (&["l", "liter", "liters", "litre", "litres"], Dim::Volume, 1.0),
    (&["m3", "m³", "cubic meter", "cubic meters"], Dim::Volume, 1000.0),
    (&["gal", "gallon", "gallons"], Dim::Volume, 3.785_411_784),
    (&["qt", "quart", "quarts"], Dim::Volume, 0.946_352_946),
    (&["pt", "pint", "pints"], Dim::Volume, 0.473_176_473),
    (&["cup", "cups"], Dim::Volume, 0.236_588_236_5),
    (&["floz", "fl oz", "fluid ounce", "fluid ounces"], Dim::Volume, 0.029_573_529_562_5),
    (&["tbsp", "tablespoon", "tablespoons"], Dim::Volume, 0.014_786_764_781_25),
    (&["tsp", "teaspoon", "teaspoons"], Dim::Volume, 0.004_928_921_593_75),
    (&["mm2", "mm²", "sqmm"], Dim::Area, 1e-6),
    (&["cm2", "cm²", "sqcm"], Dim::Area, 1e-4),
    (&["m2", "m²", "sqm", "square meter", "square meters"], Dim::Area, 1.0),
    (&["km2", "km²", "sqkm", "square kilometer", "square kilometers"], Dim::Area, 1e6),
    (&["ha", "hectare", "hectares"], Dim::Area, 1e4),
    (&["acre", "acres", "ac"], Dim::Area, 4_046.856_422_4),
    (&["ft2", "ft²", "sqft", "square foot", "square feet"], Dim::Area, 0.092_903_04),
    (&["in2", "in²", "sqin", "square inch", "square inches"], Dim::Area, 0.000_645_16),
    (&["mi2", "mi²", "sqmi", "square mile", "square miles"], Dim::Area, 2_589_988.110_336),
    (&["m/s", "mps", "meters per second"], Dim::Speed, 1.0),
    (&["km/h", "kmh", "kph", "kmph", "kilometers per hour"], Dim::Speed, 1.0 / 3.6),
    (&["mph", "mi/h", "miles per hour"], Dim::Speed, 0.447_04),
    (&["kn", "kt", "knot", "knots"], Dim::Speed, 0.514_444_444_444),
    (&["ft/s", "fps"], Dim::Speed, 0.3048),
    (&["bit", "bits"], Dim::Data, 0.125),
    (&["b", "byte", "bytes"], Dim::Data, 1.0),
    (&["kb", "kilobyte", "kilobytes"], Dim::Data, 1e3),
    (&["mb", "megabyte", "megabytes"], Dim::Data, 1e6),
    (&["gb", "gigabyte", "gigabytes"], Dim::Data, 1e9),
    (&["tb", "terabyte", "terabytes"], Dim::Data, 1e12),
    (&["pb", "petabyte", "petabytes"], Dim::Data, 1e15),
    (&["kib", "kibibyte"], Dim::Data, 1024.0),
    (&["mib", "mebibyte"], Dim::Data, 1_048_576.0),
    (&["gib", "gibibyte"], Dim::Data, 1_073_741_824.0),
    (&["tib", "tebibyte"], Dim::Data, 1_099_511_627_776.0),
    (&["kbit", "kbps", "kilobit"], Dim::Data, 125.0),
    (&["mbit", "mbps", "megabit"], Dim::Data, 125_000.0),
    (&["gbit", "gbps", "gigabit"], Dim::Data, 125_000_000.0),
    (&["ms", "millisecond", "milliseconds"], Dim::Time, 0.001),
    (&["s", "sec", "secs", "second", "seconds"], Dim::Time, 1.0),
    (&["min", "mins", "minute", "minutes"], Dim::Time, 60.0),
    (&["h", "hr", "hrs", "hour", "hours"], Dim::Time, 3600.0),
    (&["d", "day", "days"], Dim::Time, 86_400.0),
    (&["wk", "week", "weeks"], Dim::Time, 604_800.0),
    (&["mo", "month", "months"], Dim::Time, 2_629_746.0),
    (&["yr", "year", "years", "y"], Dim::Time, 31_556_952.0),
];

fn unit(name: &str) -> Option<(&'static str, Dim, f64)> {
    let n = name.trim().trim_end_matches('.').to_lowercase();
    UNITS.iter().find(|u| u.0.contains(&n.as_str())).map(|u| (u.0[0], u.1, u.2))
}

fn to_kelvin(v: f64, kind: f64) -> f64 {
    match kind as i32 {
        0 => v + 273.15,
        1 => (v - 32.0) * 5.0 / 9.0 + 273.15,
        _ => v,
    }
}

fn from_kelvin(v: f64, kind: f64) -> f64 {
    match kind as i32 {
        0 => v - 273.15,
        1 => (v - 273.15) * 9.0 / 5.0 + 32.0,
        _ => v,
    }
}

/// A conversion: value + unit labels.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    pub value: f64,
    /// "3.10686 mi"
    pub shown: String,
    /// "5 km = 3.10686 mi"
    pub line: String,
    /// "3.10686"
    pub copy: String,
}

fn unit_label(name: &str) -> String {
    match name {
        "c" => "°C".into(),
        "f" => "°F".into(),
        "k" => "K".into(),
        "kb" | "mb" | "gb" | "tb" | "pb" | "kib" | "mib" | "gib" | "tib" => {
            let mut s = name.to_uppercase();
            if s.len() == 3 {
                s.replace_range(1..2, "i");
            }
            s
        }
        "b" => "B".into(),
        other => other.into(),
    }
}

/// "5 km to mi", "100f in c", "2 gb to mb", "3.5 kg = lb". None when it isn't one.
pub fn convert(q: &str) -> Option<Conversion> {
    let l = q.trim().to_lowercase();
    let (lhs, rhs) = [" to ", " in ", " as ", " -> ", " => ", " = ", "->", "=>"].iter().find_map(|sep| l.rsplit_once(sep))?;
    let (lhs, rhs) = (lhs.trim(), rhs.trim());
    // Split "5km" / "5 km" / "-40 °f" into number and unit.
    let cut = lhs.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == ',' || c == ' ')).unwrap_or(lhs.len());
    let (num, from) = lhs.split_at(cut);
    let num = num.trim().replace(',', "");
    // The number part may be a little expression ("2*3 m to ft").
    let v: f64 = match num.parse() {
        Ok(v) => v,
        Err(_) => calc(&num)?.value,
    };
    let (fname, fd, ff) = unit(from)?;
    let (tname, td, tf) = unit(rhs)?;
    if fd != td {
        return None;
    }
    let out = if fd == Dim::Temp { from_kelvin(to_kelvin(v, ff), tf) } else { v * ff / tf };
    if !out.is_finite() {
        return None;
    }
    let shown_num = format_sig(out, 6, true);
    let shown = format!("{shown_num} {}", unit_label(tname));
    let line = format!("{} {} = {shown}", format_sig(v, 12, true), unit_label(fname));
    Some(Conversion { value: out, shown, line, copy: format_sig(out, 6, false) })
}

// ---------------------------------------------------------------- developer helpers

/// A developer answer: (title shown, what is copied, subtitle).
#[derive(Clone, Debug, PartialEq)]
pub struct Dev {
    pub shown: String,
    pub copy: String,
    pub sub: String,
}

/// Lower-case hyphenated RFC 4122 v4 UUID from 16 random bytes.
pub fn uuid_v4(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11,
        16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk.chunks(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, w) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    out
}

fn pad_be(data: &[u8]) -> Vec<u8> {
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_be_bytes());
    msg
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = [0x67452301u32, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for chunk in pad_be(data).chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, w) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74,
        0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d,
        0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e,
        0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
        0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h = [0x6a09e667u32, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    for chunk in pad_be(data).chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, w) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut o = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                o.push(B64[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

/// Standard or URL-safe base64, padding optional, whitespace ignored.
pub fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::new();
    for ch in s.chars().filter(|c| !c.is_whitespace() && *c != '=') {
        let v = match ch {
            'A'..='Z' => ch as u32 - 'A' as u32,
            'a'..='z' => ch as u32 - 'a' as u32 + 26,
            '0'..='9' => ch as u32 - '0' as u32 + 52,
            '+' | '-' => 62,
            '/' | '_' => 63,
            _ => return None,
        };
        bits = bits << 6 | v;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Percent-encode everything but unreserved characters (RFC 3986).
pub fn url_encode(s: &str) -> String {
    url_encode_with(s, false)
}

/// Same, with `plus`: a space becomes "+" (query strings, form style).
pub fn url_encode_with(s: &str, plus: bool) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b' ' if plus => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

pub fn url_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

/// Days since 1970-01-01 -> (year, month, day) (proleptic Gregorian).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "2026-12-01 10:30:00" for Unix seconds + an offset in minutes.
pub fn date_text(secs: i64, offset_min: i64) -> String {
    let t = secs + offset_min * 60;
    let (y, m, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "2026-12-01", "2026-12-01 10:30", "2026-12-01T10:30:15" (local time) -> Unix seconds.
pub fn parse_date(s: &str, offset_min: i64) -> Option<i64> {
    let s = s.trim().replace('T', " ");
    let (date, time) = s.split_once(' ').unwrap_or((&s, "00:00"));
    let dp: Vec<&str> = date.split(['-', '/', '.']).collect();
    if dp.len() != 3 || dp[0].len() != 4 {
        return None;
    }
    let (y, mo, d): (i64, u32, u32) = (dp[0].parse().ok()?, dp[1].parse().ok()?, dp[2].parse().ok()?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let tp: Vec<&str> = time.trim().split(':').collect();
    let h: i64 = tp.first()?.parse().ok()?;
    let mi: i64 = tp.get(1).map(|x| x.parse().ok()).unwrap_or(Some(0))?;
    let sec: i64 = tp.get(2).map(|x| x.parse().ok()).unwrap_or(Some(0))?;
    // A clock time, not any three numbers ("99:99"; a huge one overflows the sum below).
    if !(0..24).contains(&h) || !(0..60).contains(&mi) || !(0..60).contains(&sec) {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec - offset_min * 60)
}

/// Developer answers for a query that clearly asks: "uuid", "md5 text", "sha256 text",
/// "base64 text", "base64d SGk=", "url a b", "urld a%20b", "unix", "unix 1700000000",
/// "unix 2026-12-01 10:00", or a bare 10/13-digit timestamp. `now` = Unix seconds,
/// `offset_min` = local offset from UTC, `random` = 16 random bytes for a UUID.
pub fn dev(q: &str, now: i64, offset_min: i64, random: [u8; 16]) -> Vec<Dev> {
    let q = q.trim();
    let (kw, rest) = match q.split_once(char::is_whitespace) {
        Some((k, r)) => (k.to_lowercase(), r.trim()),
        None => (q.to_lowercase(), ""),
    };
    let mut v = Vec::new();
    let d = |shown: String, sub: &str| Dev { copy: shown.clone(), shown, sub: sub.to_string() };
    match kw.as_str() {
        "uuid" | "guid" | "uuidv4" | "guidv4" | "uuid4" if rest.is_empty() => {
            let u = uuid_v4(random);
            v.push(Dev { shown: u.clone(), copy: u.clone(), sub: "UUID v4  ·  Return copies".into() });
            v.push(Dev { shown: format!("{{{}}}", u.to_uppercase()), copy: format!("{{{}}}", u.to_uppercase()), sub: "GUID (registry form)".into() });
        }
        "md5" if !rest.is_empty() => v.push(d(hex(&md5(rest.as_bytes())), "MD5 of the text")),
        "sha1" if !rest.is_empty() => v.push(d(hex(&sha1(rest.as_bytes())), "SHA-1 of the text")),
        "sha256" | "sha" if !rest.is_empty() => v.push(d(hex(&sha256(rest.as_bytes())), "SHA-256 of the text")),
        "hash" if !rest.is_empty() => {
            v.push(d(hex(&sha256(rest.as_bytes())), "SHA-256"));
            v.push(d(hex(&sha1(rest.as_bytes())), "SHA-1"));
            v.push(d(hex(&md5(rest.as_bytes())), "MD5"));
        }
        "base64" | "b64" if !rest.is_empty() => {
            v.push(d(base64_encode(rest.as_bytes()), "Base64 encoded"));
            if let Some(t) = base64_decode(rest).and_then(|b| String::from_utf8(b).ok()).filter(|t| !t.is_empty() && !t.chars().any(|c| c.is_control() && c != '\n' && c != '\t')) {
                v.push(d(t, "Base64 decoded"));
            }
        }
        "base64d" | "b64d" | "unbase64" if !rest.is_empty() => {
            if let Some(t) = base64_decode(rest).and_then(|b| String::from_utf8(b).ok()) {
                v.push(d(t, "Base64 decoded"));
            }
        }
        "url" | "urlencode" if !rest.is_empty() => v.push(d(url_encode(rest), "URL encoded")),
        "urld" | "urldecode" if !rest.is_empty() => {
            if let Some(t) = url_decode(rest) {
                v.push(d(t, "URL decoded"));
            }
        }
        "unix" | "epoch" | "timestamp" | "now" => {
            if rest.is_empty() {
                v.push(Dev { shown: now.to_string(), copy: now.to_string(), sub: format!("Unix time now  ·  {} local", date_text(now, offset_min)) });
            } else if let Ok(n) = rest.parse::<i64>() {
                let secs = if rest.len() >= 13 { n / 1000 } else { n };
                v.push(d(date_text(secs, offset_min), "Local time"));
                v.push(d(date_text(secs, 0) + " UTC", "UTC"));
            } else if let Some(t) = parse_date(rest, offset_min) {
                v.push(Dev { shown: t.to_string(), copy: t.to_string(), sub: format!("Unix time of {rest} (local)") });
            }
        }
        _ => {
            // A bare Unix timestamp (2001..2286 in seconds, or milliseconds).
            if rest.is_empty() && (q.len() == 10 || q.len() == 13) && q.chars().all(|c| c.is_ascii_digit()) {
                let n: i64 = q.parse().unwrap_or(0);
                let secs = if q.len() == 13 { n / 1000 } else { n };
                if secs >= 1_000_000_000 {
                    v.push(d(date_text(secs, offset_min), "Unix timestamp as local time"));
                }
            }
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(q: &str) -> Option<f64> {
        calc(q).map(|r| r.value)
    }

    #[test]
    fn calculator_basics() {
        assert_eq!(c("2+2"), Some(4.0));
        assert_eq!(c("2 × (3 + 4)"), Some(14.0));
        assert_eq!(c("2^10"), Some(1024.0));
        assert_eq!(c("-2^2"), Some(-4.0));
        assert_eq!(c("10 ÷ 4"), Some(2.5));
        assert_eq!(c("(1+2"), Some(3.0));
        assert_eq!(c("2(3+4)"), Some(14.0));
        assert_eq!(c("1e3*2"), Some(2000.0));
        assert_eq!(c("42"), None);
        assert_eq!(c("-5"), None);
        assert_eq!(c("chrome"), None);
        assert_eq!(c("2+"), None);
        assert_eq!(c("1/0"), None);
        assert_eq!(c("e"), None);
    }

    #[test]
    fn calculator_depth_and_overflow() {
        // Deep nesting gives no answer instead of overflowing the stack.
        assert_eq!(c(&format!("{}1+1", "(".repeat(30_000))), None);
        assert_eq!(c(&format!("{}1+1", "-".repeat(30_000))), None);
        assert_eq!(c(&format!("{}2", "sqrt ".repeat(30_000))), None);
        assert_eq!(c(&format!("{}1+1{}", "(".repeat(40), ")".repeat(40))), Some(2.0));
        assert_eq!(c(&format!("{}2", "--".repeat(20))), None); // a signed number is no calculation
        assert_eq!(c(&format!("1+{}2", "--".repeat(20))), Some(3.0));
        // Results that overflow f64 give no answer.
        assert_eq!(c("10^400"), None);
        assert_eq!(c("1e308*10"), None);
        assert_eq!(c("fact(200)"), None);
    }

    #[test]
    fn calculator_functions_and_percent() {
        assert_eq!(c("sqrt(16)"), Some(4.0));
        assert_eq!(c("sqrt 2 * sqrt 2").map(|v| (v * 1e9).round() / 1e9), Some(2.0));
        assert_eq!(c("max(3, 9, 4)"), Some(9.0));
        assert_eq!(c("min(3,9,4)"), Some(3.0));
        assert_eq!(c("abs(-7)"), Some(7.0));
        assert_eq!(c("round(2.5)"), Some(3.0));
        assert_eq!(c("floor(2.7)+ceil(2.1)"), Some(5.0));
        assert_eq!(c("log(1000)"), Some(3.0));
        assert_eq!(c("ln(e)"), Some(1.0));
        assert_eq!(c("pow(2,8)"), Some(256.0));
        assert_eq!(c("5!"), Some(120.0));
        assert!((c("sin(pi/2)").unwrap() - 1.0).abs() < 1e-12);
        assert!((c("sin(30°)").unwrap() - 0.5).abs() < 1e-12);
        assert!((c("2pi").unwrap() - std::f64::consts::TAU).abs() < 1e-12);
        assert_eq!(c("15% of 200"), Some(30.0));
        assert_eq!(c("50%*80"), Some(40.0));
        assert_eq!(c("10%"), Some(0.1));
        assert_eq!(c("10 % 4"), Some(2.0));
    }

    #[test]
    fn calculator_bases() {
        assert_eq!(calc("0xFF").map(|r| r.shown), Some("255".into()));
        assert_eq!(calc("0b1010 + 1").map(|r| r.value), Some(11.0));
        assert_eq!(calc("255 in hex").map(|r| r.shown), Some("0xFF".into()));
        assert_eq!(calc("10 to bin").map(|r| r.copy), Some("0b1010".into()));
        assert_eq!(calc("0o17 in dec").map(|r| r.shown), Some("15".into()));
        assert_eq!(calc("1234567*1").map(|r| r.shown), Some("1,234,567".into()));
        assert_eq!(calc("1234567*1").map(|r| r.copy), Some("1234567".into()));
    }

    #[test]
    fn numbers() {
        assert_eq!(format_number(1234567.0, true), "1,234,567");
        assert_eq!(format_number(0.1 + 0.2, false), "0.3");
        assert_eq!(format_number(-2.5, true), "-2.5");
        assert_eq!(format_number(1.0 / 3.0, false), "0.333333333333");
        assert_eq!(format_sig(3.106855961, 6, false), "3.10686");
    }

    #[test]
    fn units() {
        assert_eq!(convert("5 km to mi").map(|r| r.copy), Some("3.10686".into()));
        assert_eq!(convert("100 f in c").map(|r| r.copy), Some("37.7778".into()));
        assert_eq!(convert("-40c to f").map(|r| r.copy), Some("-40".into()));
        assert_eq!(convert("0 c to k").map(|r| r.copy), Some("273.15".into()));
        assert_eq!(convert("2 gb in mb").map(|r| r.copy), Some("2000".into()));
        assert_eq!(convert("1 gib to mib").map(|r| r.copy), Some("1024".into()));
        assert_eq!(convert("1 kg = lb").map(|r| r.copy), Some("2.20462".into()));
        assert_eq!(convert("100 km/h to mph").map(|r| r.copy), Some("62.1371".into()));
        assert_eq!(convert("1 acre to m2").map(|r| r.copy), Some("4046.86".into()));
        assert_eq!(convert("1 gal to l").map(|r| r.copy), Some("3.78541".into()));
        assert_eq!(convert("90 min in h").map(|r| r.copy), Some("1.5".into()));
        assert_eq!(convert("5 km to kg"), None);
        assert_eq!(convert("chrome to edge"), None);
        assert_eq!(convert("5 km to mi").map(|r| r.line), Some("5 km = 3.10686 mi".into()));
    }

    #[test]
    fn hashes_and_encodings() {
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        assert_eq!(base64_encode(b"Hello World"), "SGVsbG8gV29ybGQ=");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_decode("SGVsbG8gV29ybGQ=").as_deref(), Some(&b"Hello World"[..]));
        assert_eq!(url_encode("a b/c"), "a%20b%2Fc");
        assert_eq!(url_decode("a%20b+c").as_deref(), Some("a b c"));
        assert_eq!(uuid_v4([0; 16]), "00000000-0000-4000-8000-000000000000");
    }

    #[test]
    fn dates() {
        assert_eq!(date_text(0, 0), "1970-01-01 00:00:00");
        assert_eq!(date_text(1_700_000_000, 0), "2023-11-14 22:13:20");
        assert_eq!(date_text(1_700_000_000, 420), "2023-11-15 05:13:20");
        assert_eq!(parse_date("2023-11-14 22:13:20", 0), Some(1_700_000_000));
        assert_eq!(parse_date("2023-11-15 05:13:20", 420), Some(1_700_000_000));
        assert_eq!(parse_date("2023-11-14 99:99", 0), None);
        assert_eq!(parse_date("2023-11-14 9000000000000000000", 0), None);
        let r = dev("unix 1700000000", 0, 0, [0; 16]);
        assert_eq!(r[1].shown, "2023-11-14 22:13:20 UTC");
        assert_eq!(dev("md5 abc", 0, 0, [0; 16])[0].copy, "900150983cd24fb0d6963f7d28e17f72");
        assert!(dev("notepad", 0, 0, [0; 16]).is_empty());
        assert_eq!(dev("1700000000", 0, 0, [0; 16]).len(), 1);
    }
}
