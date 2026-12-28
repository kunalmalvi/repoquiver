//! The parts of Go's `encoding/json` that harness config files depend on:
//! which inputs are accepted, the error messages, numbers kept as written, and
//! the exact output of `MarshalIndent`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

/// The deepest nesting the previous implementation accepted.
const MAX_DEPTH: usize = 10_000;

pub(super) type Map = BTreeMap<String, Value>;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Value {
    Null,
    Bool(bool),
    /// The literal as written, so that no precision is lost.
    Number(String),
    String(String),
    Array(Vec<Value>),
    Object(Map),
}

impl Value {
    pub fn as_object(&self) -> Option<&Map> {
        match self {
            Value::Object(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Value::String(text.to_string())
    }
}

/// An object from key and value pairs.
pub(super) fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

/// Decodes a harness config file. Anything but a single object is an error, so
/// that a file we cannot understand is never rewritten. An empty file is an
/// empty object.
pub(super) fn parse_object(raw: &[u8]) -> Result<Map, String> {
    let data = raw.strip_prefix("\u{feff}".as_bytes()).unwrap_or(raw);
    if super::markdown::trim_space(data).is_empty() {
        return Ok(Map::new());
    }
    let end = Scanner::default().first_value(data).map_err(|message| {
        format!("not valid JSON (comments and trailing commas are not supported): {message}")
    })?;
    if !data[end..].iter().all(|&c| is_space(c)) {
        return Err("not valid JSON: unexpected content after the first value".to_string());
    }
    match build(&data[..end]) {
        Some(Value::Object(map)) => Ok(map),
        _ => Err("the top-level value is not a JSON object".to_string()),
    }
}

fn is_space(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}

#[derive(Clone, Copy)]
enum State {
    BeginValue,
    BeginValueOrEmpty,
    BeginStringOrEmpty,
    BeginString,
    EndValue,
    EndTop,
    InString,
    InStringEsc,
    /// Hex digits still expected.
    InStringEscU(u8),
    Neg,
    One,
    Zero,
    Dot,
    Dot0,
    E,
    ESign,
    E0,
    /// Inside `true`, `false`, or `null`, at the given byte.
    Literal(&'static str, usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Container {
    ObjectKey,
    ObjectValue,
    Array,
}

/// What a byte meant, as far as finding the end of a value needs to know.
#[derive(PartialEq)]
enum Step {
    Continue,
    /// A `}` or `]` closed a container.
    Closed,
    /// The top-level value ended before this byte.
    End,
}

/// Go's JSON scanner, so that syntax errors are reported in the same words.
struct Scanner {
    state: State,
    stack: Vec<Container>,
}

impl Default for Scanner {
    fn default() -> Self {
        Scanner {
            state: State::BeginValue,
            stack: Vec::new(),
        }
    }
}

impl Scanner {
    /// The length of the first value in `data`.
    fn first_value(mut self, data: &[u8]) -> Result<usize, String> {
        for (at, &c) in data.iter().enumerate() {
            match self.step(c)? {
                Step::End => return Ok(at),
                Step::Closed if self.stack.is_empty() => return Ok(at + 1),
                _ => {}
            }
        }
        match self.step(b' ') {
            Ok(Step::End) => Ok(data.len()),
            _ => Err("unexpected EOF".to_string()),
        }
    }

    fn step(&mut self, c: u8) -> Result<Step, String> {
        use State::*;
        match self.state {
            BeginValue => self.begin_value(c),
            BeginValueOrEmpty => match c {
                _ if is_space(c) => Ok(Step::Continue),
                b']' => self.end_value(c),
                _ => self.begin_value(c),
            },
            BeginStringOrEmpty => match c {
                _ if is_space(c) => Ok(Step::Continue),
                b'}' => {
                    if let Some(top) = self.stack.last_mut() {
                        *top = Container::ObjectValue;
                    }
                    self.end_value(c)
                }
                _ => self.begin_string(c),
            },
            BeginString => self.begin_string(c),
            EndValue => self.end_value(c),
            EndTop => Ok(Step::End),
            InString => match c {
                b'"' => self.go(EndValue),
                b'\\' => self.go(InStringEsc),
                0..=0x1f => Err(invalid(c, "in string literal")),
                _ => Ok(Step::Continue),
            },
            InStringEsc => match c {
                b'b' | b'f' | b'n' | b'r' | b't' | b'\\' | b'/' | b'"' => self.go(InString),
                b'u' => self.go(InStringEscU(4)),
                _ => Err(invalid(c, "in string escape code")),
            },
            InStringEscU(left) => match c {
                _ if !c.is_ascii_hexdigit() => {
                    Err(invalid(c, "in \\u hexadecimal character escape"))
                }
                _ if left > 1 => self.go(InStringEscU(left - 1)),
                _ => self.go(InString),
            },
            Neg => match c {
                b'0' => self.go(Zero),
                b'1'..=b'9' => self.go(One),
                _ => Err(invalid(c, "in numeric literal")),
            },
            One if c.is_ascii_digit() => Ok(Step::Continue),
            One | Zero => match c {
                b'.' => self.go(Dot),
                b'e' | b'E' => self.go(E),
                _ => self.end_value(c),
            },
            Dot => match c {
                b'0'..=b'9' => self.go(Dot0),
                _ => Err(invalid(c, "after decimal point in numeric literal")),
            },
            Dot0 => match c {
                b'0'..=b'9' => Ok(Step::Continue),
                b'e' | b'E' => self.go(E),
                _ => self.end_value(c),
            },
            E if matches!(c, b'+' | b'-') => self.go(ESign),
            E | ESign => match c {
                b'0'..=b'9' => self.go(E0),
                _ => Err(invalid(c, "in exponent of numeric literal")),
            },
            E0 => match c {
                b'0'..=b'9' => Ok(Step::Continue),
                _ => self.end_value(c),
            },
            Literal(word, at) => {
                let want = word.as_bytes()[at];
                if c != want {
                    let context = format!("in literal {word} (expecting '{}')", want as char);
                    Err(invalid(c, &context))
                } else if at + 1 == word.len() {
                    self.go(EndValue)
                } else {
                    self.go(Literal(word, at + 1))
                }
            }
        }
    }

    fn go(&mut self, state: State) -> Result<Step, String> {
        self.state = state;
        Ok(Step::Continue)
    }

    fn begin_value(&mut self, c: u8) -> Result<Step, String> {
        match c {
            _ if is_space(c) => Ok(Step::Continue),
            b'{' => self.push(c, Container::ObjectKey, State::BeginStringOrEmpty),
            b'[' => self.push(c, Container::Array, State::BeginValueOrEmpty),
            b'"' => self.go(State::InString),
            b'-' => self.go(State::Neg),
            b'0' => self.go(State::Zero),
            b'1'..=b'9' => self.go(State::One),
            b't' => self.go(State::Literal("true", 1)),
            b'f' => self.go(State::Literal("false", 1)),
            b'n' => self.go(State::Literal("null", 1)),
            _ => Err(invalid(c, "looking for beginning of value")),
        }
    }

    fn push(&mut self, c: u8, container: Container, next: State) -> Result<Step, String> {
        self.stack.push(container);
        if self.stack.len() > MAX_DEPTH {
            return Err(invalid(c, "exceeded max depth"));
        }
        self.go(next)
    }

    fn begin_string(&mut self, c: u8) -> Result<Step, String> {
        match c {
            _ if is_space(c) => Ok(Step::Continue),
            b'"' => self.go(State::InString),
            _ => Err(invalid(c, "looking for beginning of object key string")),
        }
    }

    fn end_value(&mut self, c: u8) -> Result<Step, String> {
        let Some(&top) = self.stack.last() else {
            // Whatever follows the value is judged by the caller.
            self.state = State::EndTop;
            return Ok(Step::End);
        };
        if is_space(c) {
            return self.go(State::EndValue);
        }
        let (next_top, next) = match (top, c) {
            (Container::ObjectKey, b':') => (Some(Container::ObjectValue), State::BeginValue),
            (Container::ObjectValue, b',') => (Some(Container::ObjectKey), State::BeginString),
            (Container::Array, b',') => (Some(Container::Array), State::BeginValue),
            (Container::ObjectValue, b'}') | (Container::Array, b']') => (None, State::EndValue),
            (Container::ObjectKey, _) => return Err(invalid(c, "after object key")),
            (Container::ObjectValue, _) => return Err(invalid(c, "after object key:value pair")),
            (Container::Array, _) => return Err(invalid(c, "after array element")),
        };
        self.state = next;
        self.stack.pop();
        match next_top {
            Some(container) => {
                self.stack.push(container);
                Ok(Step::Continue)
            }
            None => Ok(Step::Closed),
        }
    }
}

/// Go's rendering of an offending byte, which it reads as a Latin-1 character.
fn invalid(c: u8, context: &str) -> String {
    let quoted = match c {
        b'\'' => "'\\''".to_string(),
        b'"' => "'\"'".to_string(),
        b'\\' => "'\\\\'".to_string(),
        b'\x07' => "'\\a'".to_string(),
        b'\x08' => "'\\b'".to_string(),
        b'\x0c' => "'\\f'".to_string(),
        b'\n' => "'\\n'".to_string(),
        b'\r' => "'\\r'".to_string(),
        b'\t' => "'\\t'".to_string(),
        b'\x0b' => "'\\v'".to_string(),
        0..=0x1f | 0x7f => format!("'\\x{c:02x}'"),
        // C1 controls, the no-break space, and the soft hyphen do not print.
        0x80..=0xa0 | 0xad => format!("'\\u{c:04x}'"),
        _ => format!("'{}'", char::from(c)),
    };
    format!("invalid character {quoted} {context}")
}

/// A container being filled.
enum Frame {
    Array(Vec<Value>),
    Object(Map, Option<String>),
}

/// Builds the value from text the scanner has accepted. Iterative, so that deep
/// nesting cannot overflow the stack.
fn build(data: &[u8]) -> Option<Value> {
    let mut stack: Vec<Frame> = Vec::new();
    let mut at = 0;
    while let Some(&c) = data.get(at) {
        let value = match c {
            b'{' => {
                stack.push(Frame::Object(Map::new(), None));
                at += 1;
                continue;
            }
            b'[' => {
                stack.push(Frame::Array(Vec::new()));
                at += 1;
                continue;
            }
            b'}' | b']' => {
                at += 1;
                match stack.pop()? {
                    Frame::Array(items) => Value::Array(items),
                    Frame::Object(map, _) => Value::Object(map),
                }
            }
            b'"' => {
                let (text, end) = unquote(data, at + 1);
                at = end;
                if let Some(Frame::Object(_, key @ None)) = stack.last_mut() {
                    *key = Some(text);
                    continue;
                }
                Value::String(text)
            }
            b't' => {
                at += 4;
                Value::Bool(true)
            }
            b'f' => {
                at += 5;
                Value::Bool(false)
            }
            b'n' => {
                at += 4;
                Value::Null
            }
            b'-' | b'0'..=b'9' => {
                let length = data[at..]
                    .iter()
                    .position(|c| !matches!(c, b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E'))
                    .unwrap_or(data.len() - at);
                let literal = String::from_utf8_lossy(&data[at..at + length]).into_owned();
                at += length;
                Value::Number(literal)
            }
            _ => {
                at += 1;
                continue;
            }
        };
        match stack.last_mut() {
            None => return Some(value),
            Some(Frame::Array(items)) => items.push(value),
            // As in Go, the last of two equal keys wins.
            Some(Frame::Object(map, key)) => {
                map.insert(key.take()?, value);
            }
        }
    }
    None
}

fn hex4(data: &[u8], at: usize) -> Option<u32> {
    if data.get(at..at + 2)? != b"\\u" {
        return None;
    }
    let digits = std::str::from_utf8(data.get(at + 2..at + 6)?).ok()?;
    u32::from_str_radix(digits, 16).ok()
}

/// Appends text, replacing each byte that is not UTF-8 with U+FFFD.
fn push_utf8(out: &mut String, bytes: &[u8]) {
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|_| char::REPLACEMENT_CHARACTER));
    }
}

/// Decodes the string starting at `at`, returning it and the offset after its
/// closing quote. Lone surrogates become U+FFFD.
fn unquote(data: &[u8], mut at: usize) -> (String, usize) {
    let mut out = String::new();
    loop {
        let plain = data[at..].iter().position(|&c| c == b'"' || c == b'\\');
        let Some(plain) = plain else {
            return (out, data.len());
        };
        push_utf8(&mut out, &data[at..at + plain]);
        at += plain;
        if data[at] == b'"' {
            return (out, at + 1);
        }
        let escape = data.get(at + 1).copied().unwrap_or(b'"');
        if escape != b'u' {
            out.push(match escape {
                b'b' => '\x08',
                b'f' => '\x0c',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                other => char::from(other),
            });
            at += 2;
            continue;
        }
        let mut code = hex4(data, at).unwrap_or(0xfffd);
        at += 6;
        if (0xd800..0xe000).contains(&code) {
            match hex4(data, at) {
                Some(low) if code < 0xdc00 && (0xdc00..0xe000).contains(&low) => {
                    code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                    at += 6;
                }
                _ => code = 0xfffd,
            }
        }
        out.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
    }
}

fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' | '\0'..='\x1f' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

fn write_members<'a>(
    out: &mut String,
    members: impl Iterator<Item = (&'a str, &'a Value)>,
    depth: usize,
) {
    out.push('{');
    let mut empty = true;
    for (key, value) in members {
        if !empty {
            out.push(',');
        }
        empty = false;
        newline(out, depth + 1);
        write_string(out, key);
        out.push_str(": ");
        write_value(out, value, depth + 1);
    }
    if !empty {
        newline(out, depth);
    }
    out.push('}');
}

fn write_value(out: &mut String, value: &Value, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(literal) => out.push_str(literal),
        Value::String(text) => write_string(out, text),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_value(out, item, depth + 1);
            }
            if !items.is_empty() {
                newline(out, depth);
            }
            out.push(']');
        }
        Value::Object(map) => write_members(out, map.iter().map(|(k, v)| (k.as_str(), v)), depth),
    }
}

/// An object as a config file: indented, keys sorted, with a final newline.
pub(super) fn to_file(map: &Map) -> String {
    let mut out = String::new();
    write_members(&mut out, map.iter().map(|(k, v)| (k.as_str(), v)), 0);
    out.push('\n');
    out
}

/// An indented object with its members in the order given.
pub(super) fn to_ordered(members: &[(&str, Value)]) -> String {
    let mut out = String::new();
    write_members(&mut out, members.iter().map(|(k, v)| (*k, v)), 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(raw: &str) -> String {
        parse_object(raw.as_bytes()).unwrap_err()
    }

    // The messages were taken from the previous implementation.
    #[test]
    fn errors_read_like_go() {
        let prefix = "not valid JSON (comments and trailing commas are not supported): ";
        for (raw, message) in [
            (
                "{\n // c\n}",
                "invalid character '/' looking for beginning of object key string",
            ),
            (
                "{\"a\":[],}",
                "invalid character '}' looking for beginning of object key string",
            ),
            (
                "[1,]",
                "invalid character ']' looking for beginning of value",
            ),
            ("{\"a\" 1}", "invalid character '1' after object key"),
            (
                "{\"a\":1 2}",
                "invalid character '2' after object key:value pair",
            ),
            ("[1 2]", "invalid character '2' after array element"),
            ("{\"a\":", "unexpected EOF"),
            ("-", "unexpected EOF"),
            ("-x", "invalid character 'x' in numeric literal"),
            (
                "1.x",
                "invalid character 'x' after decimal point in numeric literal",
            ),
            (
                "1ex",
                "invalid character 'x' in exponent of numeric literal",
            ),
            (
                "tru!",
                "invalid character '!' in literal true (expecting 'e')",
            ),
            ("\"\x01\"", "invalid character '\\x01' in string literal"),
            ("\"\\x\"", "invalid character 'x' in string escape code"),
            (
                "\"\\u12g4\"",
                "invalid character 'g' in \\u hexadecimal character escape",
            ),
            (
                "\u{a0}{}",
                "invalid character 'Â' looking for beginning of value",
            ),
            (
                "\u{feff}\u{feff}{}",
                "invalid character 'ï' looking for beginning of value",
            ),
        ] {
            assert_eq!(error(raw), format!("{prefix}{message}"), "{raw:?}");
        }
        for raw in ["{} {}", "{}x", "1 2", "12x", "\"a\"b", "{}}"] {
            assert_eq!(
                error(raw),
                "not valid JSON: unexpected content after the first value",
                "{raw:?}"
            );
        }
        for raw in ["null", "[1]", "1", "\"a\"", "true "] {
            assert_eq!(
                error(raw),
                "the top-level value is not a JSON object",
                "{raw:?}"
            );
        }
    }

    #[test]
    fn values_round_trip_like_go() {
        let map = parse_object(
            "\u{feff}{\"b\":1.50E+5,\"a\":\"<>&\\u2028\\b\\/é\u{7f}\",\"c\":[],\"d\":{},\"e\":[null,true,-0]}"
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            to_file(&map),
            "{\n  \"a\": \"\\u003c\\u003e\\u0026\\u2028\\b/é\u{7f}\",\n  \"b\": 1.50E+5,\n  \"c\": [],\n  \
             \"d\": {},\n  \"e\": [\n    null,\n    true,\n    -0\n  ]\n}\n"
        );
        let map = parse_object(
            b"{\"k\":\"\\ud800x\\udc00\\ud83d\\ude00\",\"k2\":\"\xe2\x82\",\"k2\":\"\xff\"}",
        );
        assert_eq!(
            to_file(&map.unwrap()),
            "{\n  \"k\": \"\u{fffd}x\u{fffd}😀\",\n  \"k2\": \"\u{fffd}\"\n}\n"
        );
        assert_eq!(parse_object(b" \n\t"), Ok(Map::new()));
    }

    #[test]
    fn deep_nesting_is_bounded() {
        super::super::on_deep_stack(|| {
            let deep = format!("{{\"a\":{}{}}}", "[".repeat(9_999), "]".repeat(9_999));
            assert!(parse_object(deep.as_bytes()).is_ok());
            let deeper = format!("{{\"a\":{}", "[".repeat(10_000));
            assert!(error(&deeper).ends_with("invalid character '[' exceeded max depth"));
        })
        .unwrap();
    }
}
