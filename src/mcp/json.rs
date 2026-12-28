//! JSON as the protocol needs it: members keep their order and duplicates,
//! numbers keep their literal, and output is escaped as earlier releases did.

/// Deeper input is rejected, as before.
// Encoding and dropping a value recurse, and the main thread on Windows has only
// 1 MiB of stack. No real message comes near this.
const MAX_DEPTH: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Json {
    Null,
    Bool(bool),
    /// The literal as written.
    Number(String),
    String(String),
    Array(Vec<Json>),
    /// Members in document order, duplicates included.
    Object(Vec<(String, Json)>),
}

impl From<&str> for Json {
    fn from(text: &str) -> Self {
        Json::String(text.to_string())
    }
}

impl From<String> for Json {
    fn from(text: String) -> Self {
        Json::String(text)
    }
}

impl From<bool> for Json {
    fn from(flag: bool) -> Self {
        Json::Bool(flag)
    }
}

impl From<usize> for Json {
    fn from(number: usize) -> Self {
        Json::Number(number.to_string())
    }
}

impl Json {
    pub fn object<const N: usize>(members: [(&str, Json); N]) -> Json {
        Json::Object(
            members
                .into_iter()
                .map(|(name, value)| (name.to_string(), value))
                .collect(),
        )
    }

    pub fn strings<S: AsRef<str>>(items: &[S]) -> Json {
        Json::Array(items.iter().map(|s| Json::from(s.as_ref())).collect())
    }

    /// The value of the last member with this name.
    pub fn get(&self, name: &str) -> Option<&Json> {
        match self {
            Json::Object(members) => members.iter().rev().find(|m| m.0 == name).map(|m| &m.1),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(text) => Some(text),
            _ => None,
        }
    }

    /// The name of the value's type as it appears in error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Json::Null => "null",
            Json::Bool(_) => "bool",
            Json::Number(_) => "number",
            Json::String(_) => "string",
            Json::Array(_) => "array",
            Json::Object(_) => "object",
        }
    }

    /// The compact encoding.
    pub fn encode(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, None);
        out
    }

    /// The encoding indented by two spaces.
    pub fn encode_pretty(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, Some(0));
        out
    }

    fn write(&self, out: &mut String, indent: Option<usize>) {
        let newline = |out: &mut String, depth: usize| {
            out.push('\n');
            out.extend(std::iter::repeat_n("  ", depth));
        };
        let inner = indent.map(|depth| depth + 1);
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
            Json::Number(literal) => out.push_str(literal),
            Json::String(text) => write_string(out, text),
            Json::Array(items) => {
                out.push('[');
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    if let Some(depth) = inner {
                        newline(out, depth);
                    }
                    item.write(out, inner);
                }
                if let (Some(depth), false) = (indent, items.is_empty()) {
                    newline(out, depth);
                }
                out.push(']');
            }
            Json::Object(members) => {
                out.push('{');
                for (at, (name, value)) in members.iter().enumerate() {
                    if at > 0 {
                        out.push(',');
                    }
                    if let Some(depth) = inner {
                        newline(out, depth);
                    }
                    write_string(out, name);
                    out.push(':');
                    if inner.is_some() {
                        out.push(' ');
                    }
                    value.write(out, inner);
                }
                if let (Some(depth), false) = (indent, members.is_empty()) {
                    newline(out, depth);
                }
                out.push('}');
            }
        }
    }
}

/// A quoted string, with `<`, `>`, `&` and the Unicode line separators escaped.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Text from bytes that may not be UTF-8, with one replacement character for
/// each byte that is not part of a valid sequence.
pub(crate) fn lossy(mut bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    loop {
        match std::str::from_utf8(bytes) {
            Ok(rest) => {
                out.push_str(rest);
                return out;
            }
            Err(error) => {
                let (valid, rest) = bytes.split_at(error.valid_up_to());
                out.push_str(&String::from_utf8_lossy(valid));
                out.push('\u{fffd}');
                bytes = &rest[1..];
            }
        }
    }
}

/// An unfinished array or object.
enum Open {
    Array(Vec<Json>),
    Object(Vec<(String, Json)>, String),
}

/// Parses one complete value; `None` when the input is not valid JSON.
pub(crate) fn parse(input: &[u8]) -> Option<Json> {
    let mut parser = Parser { input, at: 0 };
    let mut stack: Vec<Open> = Vec::new();
    loop {
        // Read one value, opening containers until a scalar or an empty one.
        let mut value = loop {
            parser.space();
            match parser.peek()? {
                b'[' => {
                    parser.at += 1;
                    parser.space();
                    if parser.peek()? == b']' {
                        parser.at += 1;
                        if stack.len() >= MAX_DEPTH {
                            return None;
                        }
                        break Json::Array(Vec::new());
                    }
                    stack.push(Open::Array(Vec::new()));
                }
                b'{' => {
                    parser.at += 1;
                    parser.space();
                    if parser.peek()? == b'}' {
                        parser.at += 1;
                        if stack.len() >= MAX_DEPTH {
                            return None;
                        }
                        break Json::Object(Vec::new());
                    }
                    let name = parser.name()?;
                    stack.push(Open::Object(Vec::new(), name));
                }
                _ => break parser.scalar()?,
            }
            if stack.len() > MAX_DEPTH {
                return None;
            }
        };
        // Attach it, closing every container it completes.
        loop {
            parser.space();
            let Some(open) = stack.pop() else {
                return (parser.at == input.len()).then_some(value);
            };
            let next = parser.peek()?;
            parser.at += 1;
            match (open, next) {
                (Open::Array(mut items), b',') => {
                    items.push(value);
                    stack.push(Open::Array(items));
                    break;
                }
                (Open::Array(mut items), b']') => {
                    items.push(value);
                    value = Json::Array(items);
                }
                (Open::Object(mut members, name), b',') => {
                    members.push((name, value));
                    parser.space();
                    let name = parser.name()?;
                    stack.push(Open::Object(members, name));
                    break;
                }
                (Open::Object(mut members, name), b'}') => {
                    members.push((name, value));
                    value = Json::Object(members);
                }
                _ => return None,
            }
        }
    }
}

struct Parser<'a> {
    input: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.at).copied()
    }

    fn space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// A member name and the colon after it.
    fn name(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        let name = self.string()?;
        self.space();
        if self.peek()? != b':' {
            return None;
        }
        self.at += 1;
        Some(name)
    }

    fn scalar(&mut self) -> Option<Json> {
        for (word, value) in [
            ("true", Json::Bool(true)),
            ("false", Json::Bool(false)),
            ("null", Json::Null),
        ] {
            if self.input[self.at..].starts_with(word.as_bytes()) {
                self.at += word.len();
                return Some(value);
            }
        }
        match self.peek()? {
            b'"' => self.string().map(Json::String),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Option<Json> {
        let start = self.at;
        if self.peek()? == b'-' {
            self.at += 1;
        }
        if self.peek()? == b'0' {
            self.at += 1;
        } else if self.digits() == 0 {
            return None;
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        let literal = std::str::from_utf8(&self.input[start..self.at]).ok()?;
        Some(Json::Number(literal.to_string()))
    }

    fn hex(&self, at: usize) -> Option<u32> {
        let digits = self.input.get(at..at + 4)?;
        if !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.at += 1; // the opening quote
        let mut out = String::new();
        let mut run = self.at;
        loop {
            match self.peek()? {
                b'"' => {
                    out.push_str(&lossy(&self.input[run..self.at]));
                    self.at += 1;
                    return Some(out);
                }
                b'\\' => {
                    out.push_str(&lossy(&self.input[run..self.at]));
                    let escape = *self.input.get(self.at + 1)?;
                    self.at += 2;
                    match escape {
                        b'"' | b'\\' | b'/' => out.push(char::from(escape)),
                        b'b' => out.push('\x08'),
                        b'f' => out.push('\x0c'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut code = self.hex(self.at)?;
                            self.at += 4;
                            if (0xd800..0xdc00).contains(&code)
                                && self.input[self.at..].starts_with(b"\\u")
                            {
                                if let Some(low @ 0xdc00..=0xdfff) = self.hex(self.at + 2) {
                                    code = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                                    self.at += 6;
                                }
                            }
                            // A lone surrogate becomes a replacement character.
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return None,
                    }
                    run = self.at;
                }
                0x00..=0x1f => return None,
                _ => self.at += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_encodes_like_earlier_releases() {
        let value =
            parse(br#" {"b":[1.50,true,null],"a":"<&>\u2028\ud83d\ude00\ud800","b":{}} "#).unwrap();
        assert_eq!(
            value.encode(),
            "{\"b\":[1.50,true,null],\"a\":\"\\u003c\\u0026\\u003e\\u2028😀\u{fffd}\",\"b\":{}}"
        );
        assert_eq!(value.get("b"), Some(&Json::Object(Vec::new())));
        assert_eq!(
            Json::object([("x", Json::Array(Vec::new())), ("y", Json::strings(&["z"]))])
                .encode_pretty(),
            "{\n  \"x\": [],\n  \"y\": [\n    \"z\"\n  ]\n}"
        );
    }

    #[test]
    fn rejects_what_is_not_json() {
        for bad in [
            "",
            " ",
            "01",
            "1.",
            ".5",
            "+1",
            "NaN",
            "{\"a\":1,}",
            "[1,]",
            "{a:1}",
            "\"a\tb\"",
            "1 2",
            "\u{feff}1",
            "\x0c1",
            "\"\\x\"",
            "tru",
            "[",
            "{\"a\"}",
        ] {
            assert_eq!(parse(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(
            parse(b"\"a\xff\xfe\xc3b\""),
            Some("a\u{fffd}\u{fffd}\u{fffd}b".into())
        );
    }

    #[test]
    fn nesting_is_limited() {
        let nested = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
        assert!(parse(nested(MAX_DEPTH).as_bytes()).is_some());
        assert!(parse(nested(MAX_DEPTH + 1).as_bytes()).is_none());
        assert!(parse(nested(200_000).as_bytes()).is_none());
    }
}
