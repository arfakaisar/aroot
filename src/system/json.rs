//! Small JSON reader for the settings files of other apps (Windows Terminal) and short messages.
//!
//! `parse` turns a document into a `Value` tree; the getters (`get`, `str`, `num`, ...) return
//! `None` on a missing key or a different type, so a lookup reads as one `?` chain:
//! `parse(text).ok()?.get("profiles")?.get("defaults")?.get("opacity")?.num()`.
//!
//! Standard JSON, plus what hand-edited settings files contain: `//` and `/* */` comments, a
//! trailing comma before `]` or `}`, and a UTF-8 byte order mark. Bad input is an `Err`, never a
//! panic; nesting deeper than `MAX_DEPTH` is refused (no stack overflow on hostile files).
//! Numbers are `f64` (integers are exact up to 2^53). An object keeps its members in file order,
//! duplicates included; `get` returns the last one, as most readers do. A `\u` escape of a lone
//! surrogate becomes U+FFFD.

/// Arrays and objects nested deeper than this are an error.
pub const MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    /// Members in file order.
    Obj(Vec<(String, Value)>),
}

/// Why and where (byte offset into the text) parsing stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    pub offset: usize,
    pub reason: &'static str,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.reason, self.offset)
    }
}

impl std::error::Error for Error {}

// General-purpose getters: not every one has a caller in every build.
#[allow(dead_code)]
impl Value {
    /// Member `key` of an object (the last one if it appears twice).
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.obj()?.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Element `i` of an array.
    pub fn at(&self, i: usize) -> Option<&Value> {
        self.arr()?.get(i)
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// A number without a fractional part that fits an `i64`.
    pub fn int(&self) -> Option<i64> {
        let n = self.num()?;
        (n.fract() == 0.0 && n >= i64::MIN as f64 && n < i64::MAX as f64).then_some(n as i64)
    }

    pub fn bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn arr(&self) -> Option<&[Value]> {
        match self {
            Value::Arr(a) => Some(a),
            _ => None,
        }
    }

    pub fn obj(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Obj(m) => Some(m),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

/// Parse a whole document: one value, with only whitespace and comments around it.
pub fn parse(text: &str) -> Result<Value, Error> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut p = Parser { b: text.as_bytes(), i: 0 };
    let v = p.value(0)?;
    p.ws()?;
    if p.i < p.b.len() {
        return Err(p.err("unexpected text after the value"));
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn err(&self, reason: &'static str) -> Error {
        Error { offset: self.i, reason }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// Skip whitespace and comments.
    fn ws(&mut self) -> Result<(), Error> {
        loop {
            match (self.peek(), self.b.get(self.i + 1)) {
                (Some(b' ' | b'\t' | b'\r' | b'\n'), _) => self.i += 1,
                (Some(b'/'), Some(b'/')) => {
                    while let Some(c) = self.peek() {
                        self.i += 1;
                        if c == b'\n' {
                            break;
                        }
                    }
                }
                (Some(b'/'), Some(b'*')) => {
                    let start = self.i;
                    self.i += 2;
                    loop {
                        match self.peek() {
                            None => return Err(Error { offset: start, reason: "unterminated comment" }),
                            Some(b'*') if self.b.get(self.i + 1) == Some(&b'/') => {
                                self.i += 2;
                                break;
                            }
                            Some(_) => self.i += 1,
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        self.ws()?;
        match self.peek() {
            None => Err(self.err("unexpected end of text")),
            Some(b'{') => self.object(depth + 1),
            Some(b'[') => self.array(depth + 1),
            Some(b'"') => self.string().map(Value::Str),
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'n') => self.word("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.err("unexpected character")),
        }
    }

    /// The items of an array or object up to `close`: `item` reads one, commas between them,
    /// one trailing comma allowed.
    fn list(&mut self, depth: usize, close: u8, mut item: impl FnMut(&mut Self) -> Result<(), Error>) -> Result<(), Error> {
        if depth > MAX_DEPTH {
            return Err(self.err("nested too deeply"));
        }
        self.i += 1;
        loop {
            self.ws()?;
            if self.peek() == Some(close) {
                self.i += 1;
                return Ok(());
            }
            item(self)?;
            self.ws()?;
            match self.peek() {
                Some(b',') => self.i += 1,
                Some(c) if c == close => {}
                None => return Err(self.err("unexpected end of text")),
                Some(_) => return Err(self.err(if close == b']' { "expected ',' or ']'" } else { "expected ',' or '}'" })),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, Error> {
        let mut a = Vec::new();
        self.list(depth, b']', |p| {
            a.push(p.value(depth)?);
            Ok(())
        })?;
        Ok(Value::Arr(a))
    }

    fn object(&mut self, depth: usize) -> Result<Value, Error> {
        let mut m = Vec::new();
        self.list(depth, b'}', |p| {
            if p.peek() != Some(b'"') {
                return Err(p.err("expected a member name"));
            }
            let k = p.string()?;
            p.ws()?;
            if p.peek() != Some(b':') {
                return Err(p.err("expected ':'"));
            }
            p.i += 1;
            m.push((k, p.value(depth)?));
            Ok(())
        })?;
        Ok(Value::Obj(m))
    }

    fn word(&mut self, w: &'static str, v: Value) -> Result<Value, Error> {
        if !self.b[self.i..].starts_with(w.as_bytes()) {
            return Err(self.err("unknown word"));
        }
        self.i += w.len();
        // `nullx`, `true1`: one bad token, not a value followed by junk.
        if self.peek().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err(self.err("unknown word"));
        }
        Ok(v)
    }

    /// `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`
    fn number(&mut self) -> Result<Value, Error> {
        let start = self.i;
        let digits = |p: &mut Self| {
            let s = p.i;
            while p.peek().is_some_and(|c| c.is_ascii_digit()) {
                p.i += 1;
            }
            p.i - s
        };
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        let int_at = self.i;
        match digits(self) {
            0 => return Err(self.err("expected a digit")),
            n if n > 1 && self.b[int_at] == b'0' => return Err(Error { offset: int_at, reason: "leading zero" }),
            _ => {}
        }
        if self.peek() == Some(b'.') {
            self.i += 1;
            if digits(self) == 0 {
                return Err(self.err("expected a digit"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if digits(self) == 0 {
                return Err(self.err("expected a digit"));
            }
        }
        // ASCII only, by construction.
        let s = std::str::from_utf8(&self.b[start..self.i]).map_err(|_| self.err("bad number"))?;
        match s.parse::<f64>() {
            Ok(n) if n.is_finite() => Ok(Value::Num(n)),
            _ => Err(Error { offset: start, reason: "number out of range" }),
        }
    }

    /// Four hex digits of a `\u` escape.
    fn hex4(&mut self) -> Result<u32, Error> {
        let h = self.b.get(self.i..self.i + 4).ok_or_else(|| self.err("short \\u escape"))?;
        let mut v = 0;
        for &c in h {
            let d = (c as char).to_digit(16).ok_or_else(|| self.err("bad \\u escape"))?;
            v = v * 16 + d;
        }
        self.i += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, Error> {
        let start = self.i;
        self.i += 1;
        let mut out = String::new();
        loop {
            // Copy the plain run up to the next quote, backslash or control character at once.
            let run = self.i;
            while self.peek().is_some_and(|c| c != b'"' && c != b'\\' && c >= 0x20) {
                self.i += 1;
            }
            // The text is a &str and the run stops only at ASCII bytes: always whole characters.
            out.push_str(std::str::from_utf8(&self.b[run..self.i]).map_err(|_| self.err("bad UTF-8"))?);
            match self.peek() {
                None => return Err(Error { offset: start, reason: "unterminated string" }),
                Some(b'"') => {
                    self.i += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.i += 1;
                    let Some(e) = self.peek() else { return Err(Error { offset: start, reason: "unterminated string" }) };
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let c = match hi {
                                0xd800..=0xdbff if self.b[self.i..].starts_with(b"\\u") => {
                                    let back = self.i;
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if (0xdc00..=0xdfff).contains(&lo) {
                                        char::from_u32(0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00))
                                    } else {
                                        // Not a pair: the second escape is read on its own.
                                        self.i = back;
                                        None
                                    }
                                }
                                _ => char::from_u32(hi),
                            };
                            out.push(c.unwrap_or('\u{fffd}'));
                        }
                        _ => {
                            self.i -= 1;
                            return Err(self.err("unknown escape"));
                        }
                    }
                }
                Some(_) => return Err(self.err("control character in string")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    #[test]
    fn scalars() {
        assert_eq!(parse("null"), Ok(Value::Null));
        assert_eq!(parse(" true "), Ok(Value::Bool(true)));
        assert_eq!(parse("false"), Ok(Value::Bool(false)));
        assert_eq!(parse(r#""hi""#), Ok(s("hi")));
        assert!(parse("null").unwrap().is_null());
    }

    #[test]
    fn numbers() {
        let n = |t: &str| parse(t).unwrap().num().unwrap();
        assert_eq!(n("0"), 0.0);
        assert_eq!(n("-0"), 0.0);
        assert_eq!(n("42"), 42.0);
        assert_eq!(n("-17"), -17.0);
        assert_eq!(n("3.25"), 3.25);
        assert_eq!(n("1e3"), 1000.0);
        assert_eq!(n("2.5E-2"), 0.025);
        assert_eq!(n("1e+2"), 100.0);
        assert_eq!(parse("9007199254740993").unwrap().int(), Some(9007199254740992));
        assert_eq!(parse("12").unwrap().int(), Some(12));
        assert_eq!(parse("1.5").unwrap().int(), None);
        assert_eq!(parse("1e300").unwrap().int(), None);
        for bad in ["01", "-", "+1", "1.", ".5", "1e", "1e+", "0x10", "NaN", "Infinity", "-Infinity", "1e999", "--1", "1.2.3"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn strings_and_escapes() {
        assert_eq!(parse(r#""a\"b\\c\/d""#), Ok(s("a\"b\\c/d")));
        assert_eq!(parse(r#""\b\f\n\r\t""#), Ok(s("\u{8}\u{c}\n\r\t")));
        assert_eq!(parse(r#""Aé€""#), Ok(s("Aé€")));
        // Surrogate pair: one character outside the BMP.
        assert_eq!(parse(r#""😀""#), Ok(s("😀")));
        assert_eq!(parse(r#""x𝄞y""#), Ok(s("x𝄞y")));
        // Lone or reversed surrogates: replacement characters, the rest kept.
        assert_eq!(parse(r#""\ud83d""#), Ok(s("\u{fffd}")));
        assert_eq!(parse(r#""\ude00\ud83d""#), Ok(s("\u{fffd}\u{fffd}")));
        assert_eq!(parse(r#""\ud83dx""#), Ok(s("\u{fffd}x")));
        assert_eq!(parse(r#""\ud83dA""#), Ok(s("\u{fffd}A")));
        // Raw UTF-8 passes through.
        assert_eq!(parse("\"héllo wörld ✓ 😀\""), Ok(s("héllo wörld ✓ 😀")));
        assert_eq!(parse(r#""""#), Ok(s("")));
        for bad in [r#""abc"#, r#""\x""#, r#""\u12""#, r#""\u12g4""#, "\"a\nb\"", "\"tab\there\"", r#""\"#, r#""\u"#] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn nesting() {
        let v = parse(r#"{"a": [1, {"b": [true, null]}, "x"], "c": {}}"#).unwrap();
        assert_eq!(v.get("a").and_then(|a| a.at(0)).and_then(Value::num), Some(1.0));
        assert_eq!(v.get("a").and_then(|a| a.at(1)).and_then(|o| o.get("b")).and_then(|b| b.at(0)).and_then(Value::bool), Some(true));
        assert!(v.get("a").and_then(|a| a.at(1)).and_then(|o| o.get("b")).and_then(|b| b.at(1)).is_some_and(Value::is_null));
        assert_eq!(v.get("a").and_then(|a| a.at(2)).and_then(Value::str), Some("x"));
        assert_eq!(v.get("c").and_then(Value::obj).map(<[_]>::len), Some(0));
        assert_eq!(parse("[]").unwrap().arr().map(<[_]>::len), Some(0));
        assert_eq!(parse("[[[]]]").unwrap().at(0).and_then(|a| a.at(0)).and_then(Value::arr).map(<[_]>::len), Some(0));
        // Wrong types and missing keys: None, not a panic.
        assert_eq!(v.get("a").and_then(Value::str), None);
        assert_eq!(v.get("zz"), None);
        assert_eq!(v.at(0), None);
        assert_eq!(s("x").get("a"), None);
    }

    #[test]
    fn duplicate_keys_last_wins() {
        let v = parse(r#"{"k": 1, "k": 2}"#).unwrap();
        assert_eq!(v.get("k").and_then(Value::num), Some(2.0));
        assert_eq!(v.obj().map(<[_]>::len), Some(2));
    }

    #[test]
    fn settings_file_extras() {
        let v = parse("\u{feff}// header\n{ /* a */ \"a\": [1, 2,], \"b\": { \"c\": 3, }, // end\n }\n/* tail */").unwrap();
        assert_eq!(v.get("a").and_then(Value::arr).map(<[_]>::len), Some(2));
        assert_eq!(v.get("b").and_then(|b| b.get("c")).and_then(Value::int), Some(3));
        // A comment marker inside a string is text.
        assert_eq!(parse(r#""a // b /* c */""#), Ok(s("a // b /* c */")));
    }

    #[test]
    fn malformed_is_an_error() {
        for bad in [
            "", "   ", "// only a comment", "{", "[", "}", "]", "[1 2]", "[1,,2]", "[,]", "{,}", r#"{"a" 1}"#, r#"{"a": }"#, r#"{a: 1}"#, r#"{"a": 1 "b": 2}"#, r#"{"a": 1,, "b": 2}"#, "[1] x", "1 2", "tru", "nul", "nullx",
            "True", "'a'", "/* open", "[1, /* open", "{\"a\": [}", "[\"a\": 1]", "\u{feff}",
        ] {
            let r = parse(bad);
            assert!(r.is_err(), "{bad:?} gave {r:?}");
        }
        let e = parse("[1, x]").unwrap_err();
        assert_eq!(e.offset, 4);
        assert_eq!(e.to_string(), "unexpected character at byte 4");
    }

    #[test]
    fn depth_limit() {
        let ok = format!("{}{}", "[".repeat(MAX_DEPTH), "]".repeat(MAX_DEPTH));
        assert!(parse(&ok).is_ok());
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));
        assert_eq!(parse(&deep).unwrap_err().reason, "nested too deeply");
        let objs = format!("{}1{}", r#"{"a":"#.repeat(MAX_DEPTH + 1), "}".repeat(MAX_DEPTH + 1));
        assert!(parse(&objs).is_err());
        // Far past the limit (and unterminated): still an error, not a stack overflow.
        assert!(parse(&"[".repeat(100_000)).is_err());
        assert!(parse(&r#"{"a":"#.repeat(100_000)).is_err());
    }

    #[test]
    fn arbitrary_bytes_never_panic() {
        // Every prefix of a valid document, and a few byte flips, parse or fail cleanly.
        let doc = r#"{"a": [1, -2.5e3, "xé😀", true, null, {"b": {}}], /* c */ "d": "é"}"#;
        for i in 0..=doc.len() {
            if doc.is_char_boundary(i) {
                let _ = parse(&doc[..i]);
            }
        }
        let mut x = 0x1234_5678u32;
        for _ in 0..2000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let mut b = doc.as_bytes().to_vec();
            let at = x as usize % b.len();
            let junk = b"{}[]\",:\\/*0e-tu ";
            b[at] = junk[(x >> 8) as usize % junk.len()];
            if let Ok(t) = std::str::from_utf8(&b) {
                let _ = parse(t);
            }
        }
    }
}
