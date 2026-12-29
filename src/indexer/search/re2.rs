//! Go's regular expression syntax (RE2 with Perl extensions) on top of the
//! `regex` crate: patterns match what they matched in Go, and rejected ones are
//! reported with the same message.
//!
//! The two differ where it matters for searching code: in Go `\d`, `\s`, `\w`
//! and `\b` are ASCII, a `{` that does not start a repetition is literal, and
//! `a**` is an error. The pattern is therefore parsed as Go parses it and
//! written out again in the other syntax. Captures are dropped, since only
//! whether a text matches is ever asked.

use std::fmt;

use regex::{Regex, RegexBuilder};

/// The largest repetition count, alone or nested.
const MAX_REPEAT: u64 = 1000;
const MAX_NESTING: u32 = 1000;
const SIZE_LIMIT: usize = 64 << 20;

/// Why a pattern was rejected, worded like Go's `regexp/syntax` errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Error {
    code: &'static str,
    expr: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error parsing regexp: {}: `{}`", self.code, self.expr)
    }
}

impl std::error::Error for Error {}

fn error(code: &'static str, expr: &str) -> Error {
    Error {
        code,
        expr: expr.to_string(),
    }
}

const BAD_CLASS_RANGE: &str = "invalid character class range";
const BAD_ESCAPE: &str = "invalid escape sequence";
const BAD_CAPTURE: &str = "invalid named capture";
const BAD_PERL: &str = "invalid or unsupported Perl syntax";
const BAD_REPEAT_OP: &str = "invalid nested repetition operator";
const BAD_REPEAT_SIZE: &str = "invalid repeat count";
const MISSING_BRACKET: &str = "missing closing ]";
const MISSING_PAREN: &str = "missing closing )";
const MISSING_ARGUMENT: &str = "missing argument to repetition operator";
const UNEXPECTED_PAREN: &str = "unexpected )";
const TRAILING_BACKSLASH: &str = "trailing backslash at end of expression";
const TOO_LARGE: &str = "expression too large";

/// Compiles a pattern written in Go's syntax.
#[cfg(test)]
pub(super) fn compile(pattern: &str) -> Result<Regex, Error> {
    build(pattern, false)
}

/// The same for searching code: `^` and `$` match at each line, as in grep,
/// whether lines end in "\n" or "\r\n".
pub(super) fn compile_for_lines(pattern: &str) -> Result<Regex, Error> {
    build(pattern, true)
}

fn build(pattern: &str, lines: bool) -> Result<Regex, Error> {
    let translated = Translator::new(pattern).translate()?;
    RegexBuilder::new(&translated)
        .multi_line(lines)
        .crlf(lines)
        .size_limit(SIZE_LIMIT)
        .nest_limit(MAX_NESTING)
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => error(TOO_LARGE, pattern),
            _ => error(BAD_PERL, pattern),
        })
}

struct Translator<'a> {
    pattern: &'a str,
    out: String,
    /// For each open group, the largest product of nested repetition counts
    /// among the finished items in it.
    groups: Vec<u64>,
    /// The same for the last item, if there is one that can be repeated.
    last: Option<u64>,
    /// Flag changes not written yet: a repetition after them still applies to
    /// the item before.
    flags: String,
}

impl<'a> Translator<'a> {
    fn new(pattern: &'a str) -> Self {
        Translator {
            pattern,
            out: String::with_capacity(pattern.len() * 2),
            groups: vec![1],
            last: None,
            flags: String::new(),
        }
    }

    fn translate(mut self) -> Result<String, Error> {
        let mut rest = self.pattern;
        // What followed the previous item, if that item was a repetition.
        let mut last_repeat: Option<&str> = None;
        while let Some(c) = rest.chars().next() {
            let mut repeat = None;
            match c {
                '(' if rest.starts_with("(?") => rest = self.group_flags(rest)?,
                '(' => {
                    self.open_group("(?:");
                    rest = &rest[1..];
                }
                '|' => {
                    self.finish_item();
                    self.out.push('|');
                    rest = &rest[1..];
                }
                ')' => {
                    self.close_group()?;
                    rest = &rest[1..];
                }
                '^' | '$' => {
                    // Wrapped so that a repetition can follow.
                    self.item(if c == '^' { "(?:^)" } else { "(?:$)" });
                    rest = &rest[1..];
                }
                '.' => {
                    self.item(".");
                    rest = &rest[1..];
                }
                '[' => rest = self.class(rest)?,
                '*' | '+' | '?' => {
                    repeat = Some(rest);
                    rest = self.repeat(rest, &rest[1..], None, last_repeat)?;
                }
                '{' => match repetition(rest) {
                    // A `{` that does not parse as a repetition is literal.
                    None => {
                        self.literal(u32::from('{'));
                        rest = &rest[1..];
                    }
                    Some((counts, after)) => {
                        let Some(counts) = counts else {
                            let text = &rest[..rest.len() - after.len()];
                            return Err(error(BAD_REPEAT_SIZE, text));
                        };
                        repeat = Some(rest);
                        rest = self.repeat(rest, after, Some(counts), last_repeat)?;
                    }
                },
                '\\' => rest = self.escape(rest)?,
                _ => {
                    self.literal(u32::from(c));
                    rest = &rest[c.len_utf8()..];
                }
            }
            last_repeat = repeat;
        }
        if self.groups.len() > 1 {
            return Err(error(MISSING_PAREN, self.pattern));
        }
        Ok(self.out)
    }

    fn finish_item(&mut self) {
        self.out.push_str(&std::mem::take(&mut self.flags));
        if let Some(weight) = self.last.take() {
            if let Some(group) = self.groups.last_mut() {
                *group = (*group).max(weight);
            }
        }
    }

    /// Appends something that a repetition may follow.
    fn item(&mut self, text: &str) {
        self.finish_item();
        self.out.push_str(text);
        self.last = Some(1);
    }

    fn literal(&mut self, code: u32) {
        let mut text = String::new();
        push_range(&mut text, code, code);
        if text.is_empty() {
            text.push_str(NOTHING);
        } else if let Some(c) = char::from_u32(code).filter(char::is_ascii_alphanumeric) {
            text = c.to_string();
        }
        self.item(&text);
    }

    fn open_group(&mut self, text: &str) {
        self.finish_item();
        self.out.push_str(text);
        self.groups.push(1);
    }

    fn close_group(&mut self) -> Result<(), Error> {
        self.finish_item();
        match self.groups.pop() {
            Some(weight) if !self.groups.is_empty() => {
                self.out.push(')');
                self.last = Some(weight);
                Ok(())
            }
            _ => Err(error(UNEXPECTED_PAREN, self.pattern)),
        }
    }

    /// Handles a repetition operator that starts `before`; `after` follows it.
    /// `counts` are those of a `{min,max}` operator.
    fn repeat(
        &mut self,
        before: &'a str,
        mut after: &'a str,
        counts: Option<Counts>,
        last_repeat: Option<&str>,
    ) -> Result<&'a str, Error> {
        let lazy = after.starts_with('?');
        if lazy {
            after = &after[1..];
        }
        if let Some(previous) = last_repeat {
            let text = &previous[..previous.len() - after.len()];
            return Err(error(BAD_REPEAT_OP, text));
        }
        let operator = &before[..before.len() - after.len()];
        let Some(weight) = self.last else {
            return Err(error(MISSING_ARGUMENT, operator));
        };
        match counts {
            None => self.out.push_str(operator),
            Some((min, max)) => {
                let count = max.unwrap_or(min);
                let nested = if max == Some(0) {
                    1
                } else {
                    weight.saturating_mul(count.max(1))
                };
                if (min >= 2 || max.is_some_and(|m| m >= 2)) && nested > MAX_REPEAT {
                    return Err(error(BAD_REPEAT_SIZE, operator));
                }
                let upper = match max {
                    Some(max) if max == min => String::new(),
                    Some(max) => format!(",{max}"),
                    None => ",".to_string(),
                };
                let lazy = if lazy { "?" } else { "" };
                self.out.push_str(&format!("{{{min}{upper}}}{lazy}"));
                self.last = Some(nested);
            }
        }
        Ok(after)
    }

    /// `(?flags)`, `(?flags:`, or a named group.
    fn group_flags(&mut self, start: &'a str) -> Result<&'a str, Error> {
        let bytes = start.as_bytes();
        let with_p = bytes.len() > 4 && bytes[2] == b'P' && bytes[3] == b'<';
        let without_p = bytes.len() > 3 && bytes[2] == b'<';
        if with_p || without_p {
            let Some(end) = start.find('>') else {
                return Err(error(BAD_CAPTURE, start));
            };
            let name = &start[if with_p { 4 } else { 3 }..end];
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return Err(error(BAD_CAPTURE, &start[..=end]));
            }
            self.open_group("(?:");
            return Ok(&start[end + 1..]);
        }

        // Each flag as last written: set or cleared.
        let mut flags: Vec<(char, bool)> = Vec::new();
        let mut negated = false;
        let mut saw_flag = false;
        let mut rest = &start[2..];
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                'i' | 'm' | 's' | 'U' => {
                    flags.retain(|&(flag, _)| flag != c);
                    flags.push((c, !negated));
                    saw_flag = true;
                }
                '-' if !negated => {
                    negated = true;
                    saw_flag = false;
                }
                ':' | ')' if !negated || saw_flag => {
                    let list = |set: bool| -> String {
                        let chosen = flags.iter().filter(|(_, on)| *on == set);
                        chosen.map(|(flag, _)| flag).collect()
                    };
                    let (on, mut off) = (list(true), list(false));
                    if !off.is_empty() {
                        off.insert(0, '-');
                    }
                    if c == ':' {
                        self.open_group(&format!("(?{on}{off}:"));
                    } else if !flags.is_empty() {
                        self.flags.push_str(&format!("(?{on}{off})"));
                    }
                    return Ok(rest);
                }
                _ => break,
            }
        }
        Err(error(BAD_PERL, &start[..start.len() - rest.len()]))
    }

    /// A backslash sequence outside a character class.
    fn escape(&mut self, start: &'a str) -> Result<&'a str, Error> {
        match start.as_bytes().get(1) {
            Some(b'A') => self.item("(?:\\A)"),
            Some(b'z') => self.item("(?:\\z)"),
            Some(b'b') => self.item("(?-u:\\b)"),
            Some(b'B') => self.item("(?-u:\\B)"),
            Some(b'C') => return Err(error(BAD_ESCAPE, &start[..2])),
            Some(b'Q') => {
                let quoted = &start[2..];
                let (text, rest) = quoted.split_once("\\E").unwrap_or((quoted, ""));
                for c in text.chars() {
                    self.literal(u32::from(c));
                }
                return Ok(rest);
            }
            Some(b'p' | b'P') => {
                let (class, rest) = unicode_class(start)?;
                self.item(&class);
                return Ok(rest);
            }
            _ => {
                if let Some((class, rest)) = perl_class(start) {
                    self.item(&format!("[{class}]"));
                    return Ok(rest);
                }
                let (code, rest) = escaped_char(start)?;
                self.literal(code);
                return Ok(rest);
            }
        }
        Ok(&start[2..])
    }

    /// A bracketed character class.
    fn class(&mut self, start: &'a str) -> Result<&'a str, Error> {
        let mut rest = &start[1..];
        let negated = rest.starts_with('^');
        if negated {
            rest = &rest[1..];
        }
        let mut items = String::new();
        // `]` and `-` are ordinary characters when they come first.
        let mut first = true;
        while first || !rest.starts_with(']') {
            first = false;
            if rest.len() > 2 && rest.starts_with("[:") {
                if let Some(end) = rest[2..].find(":]") {
                    let (name, after) = rest.split_at(end + 4);
                    if !is_posix_class(name) {
                        return Err(error(BAD_CLASS_RANGE, name));
                    }
                    items.push_str(name);
                    rest = after;
                    continue;
                }
            }
            if rest.starts_with("\\p") || rest.starts_with("\\P") {
                let (class, after) = unicode_class(rest)?;
                items.push_str(&class);
                rest = after;
                continue;
            }
            if let Some((class, after)) = perl_class(rest) {
                // A negated class has to stay a class of its own.
                if class.starts_with('^') {
                    items.push_str(&format!("[{class}]"));
                } else {
                    items.push_str(class);
                }
                rest = after;
                continue;
            }
            let range = rest;
            let (low, after) = class_member(rest, start)?;
            rest = after;
            let mut high = low;
            if rest.len() >= 2 && rest.starts_with('-') && rest.as_bytes()[1] != b']' {
                let (code, after) = class_member(&rest[1..], start)?;
                rest = after;
                high = code;
                if high < low {
                    let text = &range[..range.len() - rest.len()];
                    return Err(error(BAD_CLASS_RANGE, text));
                }
            }
            push_range(&mut items, low, high);
        }
        if items.is_empty() {
            self.item(NOTHING);
        } else {
            let negation = if negated { "^" } else { "" };
            self.item(&format!("[{negation}{items}]"));
        }
        Ok(&rest[1..])
    }
}

/// A class that matches no character.
const NOTHING: &str = "[^\\x00-\\x{10FFFF}]";

/// Writes a range of code points for use inside or outside a class, leaving
/// out surrogates, which no text contains.
fn push_range(out: &mut String, low: u32, high: u32) {
    let low = if (0xD800..=0xDFFF).contains(&low) {
        0xE000
    } else {
        low
    };
    let high = if (0xD800..=0xDFFF).contains(&high) {
        0xD7FF
    } else {
        high
    };
    if low < high {
        out.push_str(&format!("\\x{{{low:X}}}-\\x{{{high:X}}}"));
    } else if low == high {
        out.push_str(&format!("\\x{{{low:X}}}"));
    }
}

/// The minimum and maximum of a repetition; no maximum is `None`.
type Counts = (u64, Option<u64>);

/// `{n}`, `{n,}`, or `{n,m}` at the start of `text` and what follows it. The
/// counts are `None` when they are too large or out of order.
fn repetition(text: &str) -> Option<(Option<Counts>, &str)> {
    let (min, rest) = count(&text[1..])?;
    let (max, rest) = if let Some(rest) = rest.strip_prefix(',') {
        if rest.starts_with('}') {
            (None, rest)
        } else {
            let (max, rest) = count(rest)?;
            (Some(max), rest)
        }
    } else {
        (Some(min), rest)
    };
    let after = rest.strip_prefix('}')?;
    let valid = min <= MAX_REPEAT && max.is_none_or(|max| max <= MAX_REPEAT && min <= max);
    Some((valid.then_some((min, max)), after))
}

/// A decimal count without leading zeros, capped well above the limit.
fn count(text: &str) -> Option<(u64, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || (digits > 1 && text.starts_with('0')) {
        return None;
    }
    let (number, rest) = text.split_at(digits);
    let value = number.parse().unwrap_or(u64::MAX);
    Some((value, rest))
}

/// `\d`, `\s`, `\w` and their negations, as the inside of a class.
fn perl_class(text: &str) -> Option<(&'static str, &str)> {
    let class = match text.get(..2)? {
        "\\d" => "0-9",
        "\\D" => "^0-9",
        "\\s" => "\\t\\n\\x0C\\r ",
        "\\S" => "^\\t\\n\\x0C\\r ",
        "\\w" => "0-9A-Za-z_",
        "\\W" => "^0-9A-Za-z_",
        _ => return None,
    };
    Some((class, &text[2..]))
}

fn is_posix_class(name: &str) -> bool {
    let inner = &name[2..name.len() - 2];
    let inner = inner.strip_prefix('^').unwrap_or(inner);
    [
        "alnum", "alpha", "ascii", "blank", "cntrl", "digit", "graph", "lower", "print", "punct",
        "space", "upper", "word", "xdigit",
    ]
    .contains(&inner)
}

/// `\pL`, `\p{Greek}` and their negations: a general category or a script.
fn unicode_class(text: &str) -> Result<(String, &str), Error> {
    let mut negated = text.as_bytes()[1] == b'P';
    let body = &text[2..];
    let Some(c) = body.chars().next() else {
        return Err(error(BAD_CLASS_RANGE, text));
    };
    let (mut name, rest) = if c == '{' {
        let Some(end) = text.find('}') else {
            return Err(error(BAD_CLASS_RANGE, text));
        };
        (&text[3..end], &text[end + 1..])
    } else {
        body.split_at(c.len_utf8())
    };
    let sequence = &text[..text.len() - rest.len()];
    if let Some(inner) = name.strip_prefix('^') {
        negated = !negated;
        name = inner;
    }
    const CATEGORIES: &[&str] = &[
        "Any", "C", "Cc", "Cf", "Co", "L", "Ll", "Lm", "Lo", "Lt", "Lu", "M", "Mc", "Me", "Mn",
        "N", "Nd", "Nl", "No", "P", "Pc", "Pd", "Pe", "Pf", "Pi", "Po", "Ps", "S", "Sc", "Sk",
        "Sm", "So", "Z", "Zl", "Zp", "Zs",
    ];
    let property = if CATEGORIES.contains(&name) {
        name.to_string()
    } else {
        let script = name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
            && Regex::new(&format!("\\p{{sc={name}}}")).is_ok();
        if !script {
            return Err(error(BAD_CLASS_RANGE, sequence));
        }
        format!("sc={name}")
    };
    let letter = if negated { 'P' } else { 'p' };
    Ok((format!("\\{letter}{{{property}}}"), rest))
}

/// One character of a class, possibly escaped.
fn class_member<'a>(text: &'a str, class: &str) -> Result<(u32, &'a str), Error> {
    if text.starts_with('\\') {
        return escaped_char(text);
    }
    match text.chars().next() {
        Some(c) => Ok((u32::from(c), &text[c.len_utf8()..])),
        None => Err(error(MISSING_BRACKET, class)),
    }
}

/// The code point an escape sequence stands for, and what follows it.
fn escaped_char(start: &str) -> Result<(u32, &str), Error> {
    let mut chars = start[1..].chars();
    let Some(c) = chars.next() else {
        return Err(error(TRAILING_BACKSLASH, ""));
    };
    let invalid = |rest: &str| error(BAD_ESCAPE, &start[..start.len() - rest.len()]);
    let octal = |c: Option<char>| c.and_then(|c| c.to_digit(8));
    let code = match c {
        // A single non-zero digit would be a backreference.
        '1'..='7' if octal(chars.clone().next()).is_none() => {
            return Err(invalid(chars.as_str()));
        }
        '0'..='7' => {
            let mut code = u32::from(c) - u32::from('0');
            for _ in 1..3 {
                let Some(digit) = octal(chars.clone().next()) else {
                    break;
                };
                code = code * 8 + digit;
                chars.next();
            }
            code
        }
        'x' => match chars.next() {
            Some('{') => {
                let mut code = 0;
                let mut digits = 0;
                loop {
                    let next = chars.next();
                    if next == Some('}') && digits > 0 {
                        break code;
                    }
                    let Some(digit) = next.and_then(|c| c.to_digit(16)) else {
                        return Err(invalid(chars.as_str()));
                    };
                    code = code * 16 + digit;
                    if code > u32::from(char::MAX) {
                        return Err(invalid(chars.as_str()));
                    }
                    digits += 1;
                }
            }
            first => {
                let high = first.and_then(|c| c.to_digit(16));
                let low = chars.next().and_then(|c| c.to_digit(16));
                match (high, low) {
                    (Some(high), Some(low)) => high * 16 + low,
                    _ => return Err(invalid(chars.as_str())),
                }
            }
        },
        'a' => 7,
        'f' => 12,
        'n' => 10,
        'r' => 13,
        't' => 9,
        'v' => 11,
        // Escaped punctuation is always itself.
        c if c.is_ascii() && !c.is_ascii_alphanumeric() => u32::from(c),
        _ => return Err(invalid(chars.as_str())),
    };
    Ok((code, chars.as_str()))
}

#[cfg(test)]
mod tests {
    use super::compile;

    fn matches(pattern: &str, text: &str) -> bool {
        compile(pattern).unwrap().is_match(text)
    }

    #[test]
    fn perl_classes_and_boundaries_are_ascii() {
        assert!(matches(r"\w+", "abc_1"));
        assert!(!matches(r"^\w+$", "é"));
        assert!(matches(r"^\W$", "é"));
        assert!(!matches(r"\d", "٣"));
        assert!(!matches(r"\s", "\u{b}"));
        assert!(matches(r"[[:space:]]", "\u{b}"));
        assert!(matches(r"\bfoo\b", "éfooé"));
        assert!(matches(r"^[^\d\s]+$", "ab"));
        assert!(!matches(r"^[\W]+$", "ab"));
        assert!(matches(r"(?i)^straße$", "STRAẞE"));
    }

    #[test]
    fn syntax_that_differs_keeps_its_go_meaning() {
        for (pattern, text) in [
            ("a{", "a{"),
            ("a{,3}", "a{,3}"),
            ("x{01}", "x{01}"),
            (r"\<a\>", "<a>"),
            ("[[]", "["),
            ("[]a]", "]"),
            ("[a&&b]", "&"),
            (r"\Q(a.b)*\E+", "(a.b)**"),
            (r"\101\x41\x{41}", "AAA"),
            ("(?P<name>a)(?<name>b)", "ab"),
            ("a(?i)*b", "aab"),
            ("(?)x", "x"),
            (r"^*x", "x"),
            (r"\pL\p{Greek}\PN", "aβc"),
            ("[^[:^alpha:]]", "a"),
        ] {
            assert!(matches(pattern, text), "{pattern} against {text}");
        }
        assert!(!matches("[a-z&&[b]]", "b"));
    }

    #[test]
    fn errors_read_like_go() {
        for (pattern, message) in [
            ("foo(", "missing closing ): `foo(`"),
            ("foo)", "unexpected ): `foo)`"),
            ("a[b", "missing closing ]: `[b`"),
            ("[z-a]", "invalid character class range: `z-a`"),
            ("[[:nope:]]", "invalid character class range: `[:nope:]`"),
            (r"\p{Nope}", r"invalid character class range: `\p{Nope}`"),
            ("*a", "missing argument to repetition operator: `*`"),
            ("a|+?", "missing argument to repetition operator: `+?`"),
            ("(?i){2}", "missing argument to repetition operator: `{2}`"),
            ("a**", "invalid nested repetition operator: `**`"),
            ("a{2}+", "invalid nested repetition operator: `{2}+`"),
            ("a{1001}", "invalid repeat count: `{1001}`"),
            ("a{2,1}", "invalid repeat count: `{2,1}`"),
            ("(a{100}){11}", "invalid repeat count: `{11}`"),
            (r"\1", r"invalid escape sequence: `\1`"),
            (r"\q", r"invalid escape sequence: `\q`"),
            (r"\C", r"invalid escape sequence: `\C`"),
            (r"\xzz", r"invalid escape sequence: `\xzz`"),
            ("(?=a)", "invalid or unsupported Perl syntax: `(?=`"),
            ("(?P<a-b>x)", "invalid named capture: `(?P<a-b>`"),
            ("a\\", "trailing backslash at end of expression: ``"),
        ] {
            let error = compile(pattern).err().map(|e| e.to_string());
            let want = format!("error parsing regexp: {message}");
            assert_eq!(error.as_deref(), Some(want.as_str()), "{pattern}");
        }
    }
}
