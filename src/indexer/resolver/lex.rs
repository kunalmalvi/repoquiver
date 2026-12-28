//! Just enough lexing for the declaration-based resolvers: blank comments and
//! literal text, then collect the names that code refers to.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// The longest namespace, module path, or declared name the resolvers follow.
/// Real ones are far shorter; a hostile file can repeat one of half its size in
/// every result.
pub(super) const MAX_NAME_BYTES: usize = 512;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Dialect {
    CSharp,
    Java,
    Kotlin,
    Swift,
    Php,
    /// PHP inside markup the templating engine also reads (Blade).
    PhpTemplate,
    Ruby,
}

impl Dialect {
    fn is_php(self) -> bool {
        matches!(self, Dialect::Php | Dialect::PhpTemplate)
    }
}

/// An open string literal.
#[derive(Default)]
struct Quote {
    close: Vec<u8>,
    /// Introduces a character that is taken literally; empty for none.
    escape: Vec<u8>,
    /// What opens embedded code, and the byte that closes it.
    interpolation: Option<(Vec<u8>, u8)>,
    /// A doubled closing quote is literal text (C# verbatim strings).
    doubled_close: bool,
    /// A doubled interpolation brace is literal text (C#).
    doubled_open: bool,
    multiline: bool,
    /// The closing quote and the interpolation are runs of one byte (C# raw
    /// strings), so a shorter run of that byte is text.
    runs: bool,
}

impl Quote {
    fn simple(close: u8, multiline: bool) -> Quote {
        Quote {
            close: vec![close],
            escape: b"\\".to_vec(),
            multiline,
            ..Quote::default()
        }
    }
}

enum Frame {
    /// Code embedded in a string, until the unbalanced `close` byte.
    Code {
        open: u8,
        close: u8,
        depth: usize,
    },
    Quote(Quote),
}

struct Lexer<'a> {
    source: &'a [u8],
    out: Vec<u8>,
    at: usize,
    /// Where a line break was last searched for, and where it was found.
    newline: (usize, usize),
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.source[self.at..]
    }

    /// Blanks up to `end`, keeping line breaks, and moves there.
    fn blank_to(&mut self, end: usize) {
        let end = end.min(self.source.len());
        for byte in &mut self.out[self.at..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        self.at = end;
    }

    /// Where `needle` next starts, or the end of the source.
    fn find(&self, from: usize, needle: &[u8]) -> usize {
        self.find_before(from, self.source.len(), needle)
    }

    /// Where `needle` next starts and ends before `to`, or `to`.
    fn find_before(&self, from: usize, to: usize, needle: &[u8]) -> usize {
        self.source[from.min(to)..to]
            .windows(needle.len())
            .position(|w| w == needle)
            .map_or(to, |at| from + at)
    }

    /// The next line break. Remembered, as one line may be asked about for each
    /// of the heredocs or comments on it.
    fn line_end(&mut self, from: usize) -> usize {
        let (searched, found) = self.newline;
        if from < searched || from > found {
            self.newline = (from, self.find(from, b"\n"));
        }
        self.newline.1
    }

    /// The last byte before `at` on this line that is not a space.
    fn previous(&self) -> Option<u8> {
        self.out[..self.at]
            .iter()
            .rev()
            .take_while(|&&b| b != b'\n')
            .find(|&&b| !matches!(b, b' ' | b'\t' | b'\r'))
            .copied()
    }

    /// Blanks a `/* */` comment.
    fn block_comment(&mut self, nests: bool) {
        let mut end = self.at + 2;
        let mut depth = 1;
        while end < self.source.len() && depth > 0 {
            if self.source[end..].starts_with(b"*/") {
                depth -= 1;
                end += 2;
            } else if nests && self.source[end..].starts_with(b"/*") {
                depth += 1;
                end += 2;
            } else {
                end += 1;
            }
        }
        self.blank_to(end);
    }

    /// Advances through PHP's surrounding markup to the next opening tag.
    fn markup(&mut self) {
        let tag = self.find(self.at, b"<?");
        self.blank_to(tag);
        let skip = if self.rest().starts_with(b"<?php") {
            5
        } else if self.rest().starts_with(b"<?=") {
            3
        } else {
            2
        };
        self.blank_to(self.at + skip);
    }

    /// Blanks the body of a heredoc that starts on the next line and ends at a
    /// line beginning with `terminator`.
    fn heredoc_body(&mut self, terminator: &[u8]) {
        while self.at < self.source.len() {
            let end = self.line_end(self.at);
            let line = &self.source[self.at..end];
            let text = line.trim_ascii_start();
            if text.starts_with(terminator)
                && text.get(terminator.len()).is_none_or(|&b| !is_word(b))
            {
                self.at += line.len() - text.len() + terminator.len();
                return;
            }
            self.blank_to(end + 1);
        }
    }
}

/// What begins at the cursor.
enum Opening {
    /// A string literal, and the length of its opener.
    Quote(Quote, usize),
    /// String prefixes with no quote after them, and their length. None of them
    /// starts a string, and reading the run again from each would be quadratic.
    Prefixes(usize),
}

fn opening_quote(lexer: &Lexer, dialect: Dialect) -> Option<Opening> {
    let opened = |(quote, length)| Opening::Quote(quote, length);
    let rest = lexer.rest();
    let run = |from: usize, byte: u8| rest[from..].iter().take_while(|&&b| b == byte).count();
    let first = *rest.first()?;
    match dialect {
        Dialect::CSharp => {
            let mut at = 0;
            let (mut dollars, mut verbatim) = (0, false);
            while let Some(&prefix @ (b'$' | b'@')) = rest.get(at) {
                dollars += usize::from(prefix == b'$');
                verbatim |= prefix == b'@';
                at += 1;
            }
            let quotes = run(at, b'"');
            if quotes >= 3 {
                let quote = Quote {
                    close: vec![b'"'; quotes],
                    interpolation: (dollars > 0).then(|| (vec![b'{'; dollars], b'}')),
                    multiline: true,
                    runs: true,
                    ..Quote::default()
                };
                return Some(Opening::Quote(quote, at + quotes));
            }
            if quotes == 0 {
                return match at {
                    0 => (first == b'\'').then(|| Opening::Quote(Quote::simple(b'\'', false), 1)),
                    _ => Some(Opening::Prefixes(at)),
                };
            }
            let mut quote = Quote::simple(b'"', verbatim);
            if verbatim {
                quote.escape.clear();
            }
            quote.doubled_close = verbatim;
            quote.doubled_open = dollars > 0;
            quote.interpolation = (dollars > 0).then(|| (b"{".to_vec(), b'}'));
            Some(Opening::Quote(quote, at + 1))
        }
        Dialect::Java | Dialect::Kotlin => {
            let kotlin = dialect == Dialect::Kotlin;
            let template = || kotlin.then(|| (b"${".to_vec(), b'}'));
            if rest.starts_with(b"\"\"\"") {
                let mut quote = Quote {
                    close: b"\"\"\"".to_vec(),
                    interpolation: template(),
                    multiline: true,
                    ..Quote::default()
                };
                if !kotlin {
                    quote.escape = b"\\".to_vec();
                }
                return Some(Opening::Quote(quote, 3));
            }
            match first {
                b'"' => {
                    let mut quote = Quote::simple(b'"', false);
                    quote.interpolation = template();
                    Some(Opening::Quote(quote, 1))
                }
                b'\'' => Some(Opening::Quote(Quote::simple(b'\'', false), 1)),
                _ => None,
            }
        }
        Dialect::Swift => {
            let hashes = run(0, b'#');
            // No more than three count, so that a long run is not read again for
            // each string in it.
            let quotes = rest[hashes..]
                .iter()
                .take(3)
                .take_while(|&&b| b == b'"')
                .count();
            if quotes == 0 {
                return (hashes > 0).then_some(Opening::Prefixes(hashes));
            }
            // "" is an empty string; three quotes open a multiline one.
            let quotes = if quotes == 3 { 3 } else { 1 };
            let mut close = vec![b'"'; quotes];
            close.resize(quotes + hashes, b'#');
            let mut escape = vec![b'\\'];
            escape.resize(1 + hashes, b'#');
            let interpolation = [escape.as_slice(), b"("].concat();
            let quote = Quote {
                close,
                escape,
                interpolation: Some((interpolation, b')')),
                multiline: quotes == 3,
                ..Quote::default()
            };
            Some(Opening::Quote(quote, hashes + quotes))
        }
        Dialect::Php | Dialect::PhpTemplate => matches!(first, b'"' | b'\'' | b'`')
            .then(|| Opening::Quote(Quote::simple(first, true), 1)),
        Dialect::Ruby => match first {
            b'\'' => Some(Opening::Quote(Quote::simple(first, true), 1)),
            b'"' | b'`' => {
                let mut quote = Quote::simple(first, true);
                quote.interpolation = Some((b"#{".to_vec(), b'}'));
                Some(Opening::Quote(quote, 1))
            }
            b'/' => {
                // A slash where a value is expected starts a regex.
                let starts = lexer
                    .previous()
                    .is_none_or(|b| b"=(,~!&|?:[{;".contains(&b));
                (starts && !matches!(rest.get(1), Some(b' ' | b'=')))
                    .then(|| Opening::Quote(Quote::simple(b'/', false), 1))
            }
            b'%' => percent_literal(lexer).map(opened),
            _ => None,
        },
    }
}

/// Ruby's `%w[...]`, `%q(...)`, and friends.
fn percent_literal(lexer: &Lexer) -> Option<(Quote, usize)> {
    if lexer.previous().is_some_and(|b| is_word(b) || b == b')') {
        return None;
    }
    let rest = lexer.rest();
    let kind = rest.get(1).copied().filter(u8::is_ascii_alphabetic);
    let at = 1 + usize::from(kind.is_some());
    let close = match rest.get(at)? {
        b'[' => b']',
        b'(' => b')',
        b'{' => b'}',
        b'<' => b'>',
        b'|' => b'|',
        _ => return None,
    };
    let mut quote = Quote::simple(close, true);
    if matches!(kind, None | Some(b'Q' | b'W' | b'I' | b'r' | b'x')) {
        quote.interpolation = Some((b"#{".to_vec(), b'}'));
    }
    Some((quote, at + 1))
}

/// The terminator of a heredoc opening at the cursor, with the opener's length.
fn heredoc_opener(rest: &[u8], dialect: Dialect) -> Option<(Vec<u8>, usize)> {
    let mut at = if dialect.is_php() {
        rest.starts_with(b"<<<").then_some(3)?
    } else {
        (dialect == Dialect::Ruby && rest.starts_with(b"<<")).then_some(2)?
    };
    let indented = matches!(rest.get(at), Some(b'~' | b'-'));
    at += usize::from(indented);
    while dialect.is_php() && rest.get(at) == Some(&b' ') {
        at += 1;
    }
    let quoted = matches!(rest.get(at), Some(b'"' | b'\''));
    at += usize::from(quoted);
    let length = rest[at..].iter().take_while(|&&b| is_word(b)).count();
    let word = &rest[at..at + length];
    // `list <<item` appends; a heredoc name is quoted or conventionally upper case.
    let plausible = dialect.is_php() || indented || quoted || word.first()?.is_ascii_uppercase();
    (length > 0 && plausible).then(|| (word.to_vec(), at + length + usize::from(quoted)))
}

/// The char boundary of `text` at or before `at`.
pub(super) fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The source with comments and literal text replaced by spaces. Quotes, line
/// breaks, byte offsets, and interpolated code are kept.
pub(super) fn code_only(source: &str, dialect: Dialect) -> String {
    let mut lexer = Lexer {
        source: source.as_bytes(),
        out: source.as_bytes().to_vec(),
        at: 0,
        newline: (usize::MAX, 0),
    };
    let mut frames: Vec<Frame> = Vec::new();
    let mut heredocs: Vec<Vec<u8>> = Vec::new();
    if dialect == Dialect::Php {
        lexer.markup();
    }
    while lexer.at < lexer.source.len() {
        if let Some(Frame::Quote(quote)) = frames.last() {
            match string_step(&mut lexer, quote) {
                Step::Stay => {}
                Step::Close => {
                    frames.pop();
                }
                Step::Embed(open, close) => frames.push(Frame::Code {
                    open,
                    close,
                    depth: 0,
                }),
            }
            continue;
        }
        let byte = lexer.source[lexer.at];
        if let Some(Frame::Code { open, close, depth }) = frames.last_mut() {
            if byte == *open {
                *depth += 1;
            } else if byte == *close {
                if *depth == 0 {
                    frames.pop();
                    lexer.blank_to(lexer.at + 1);
                    continue;
                }
                *depth -= 1;
            }
        }
        if byte == b'\n' {
            lexer.at += 1;
            for terminator in heredocs.drain(..) {
                lexer.heredoc_body(&terminator);
            }
            continue;
        }
        if skip_comment(&mut lexer, dialect) {
            continue;
        }
        if let Some((terminator, length)) = heredoc_opener(lexer.rest(), dialect) {
            heredocs.push(terminator);
            lexer.at += length;
            continue;
        }
        if dialect == Dialect::Ruby && skip_character(&mut lexer) {
            continue;
        }
        match opening_quote(&lexer, dialect) {
            Some(Opening::Quote(quote, length)) => {
                lexer.at += length;
                frames.push(Frame::Quote(quote));
            }
            Some(Opening::Prefixes(length)) => lexer.at += length,
            None => lexer.at += 1,
        }
    }
    // Only whole characters are blanked, so this stays valid UTF-8.
    String::from_utf8_lossy(&lexer.out).into_owned()
}

enum Step {
    Stay,
    Close,
    Embed(u8, u8),
}

/// Consumes the next piece of a string literal.
fn string_step(lexer: &mut Lexer, quote: &Quote) -> Step {
    let at = lexer.at;
    let rest = &lexer.source[at..];
    let open = quote.interpolation.as_ref().map(|(open, _)| open);
    if quote.runs {
        let wanted = match rest[0] {
            b'"' => quote.close.len(),
            b'{' => open.map_or(0, Vec::len),
            _ => 0,
        };
        let run = rest.iter().take(wanted).take_while(|&&b| b == rest[0]);
        let run = run.count();
        if run < wanted {
            // No position in the run holds the delimiter; comparing at each
            // would be quadratic.
            lexer.blank_to(at + run);
            return Step::Stay;
        }
    }
    let doubled = [
        quote.doubled_close.then_some(&quote.close),
        open.filter(|_| quote.doubled_open),
    ];
    for unit in doubled.into_iter().flatten() {
        if rest.starts_with(unit) && rest[unit.len()..].starts_with(unit) {
            lexer.blank_to(at + unit.len() * 2);
            return Step::Stay;
        }
    }
    if let Some((open, close)) = &quote.interpolation {
        if rest.starts_with(open) {
            lexer.blank_to(at + open.len());
            let bracket = if *close == b')' { b'(' } else { b'{' };
            return Step::Embed(bracket, *close);
        }
        // Kotlin's "$name" needs no braces; keep the name visible.
        if open == b"${" && rest[0] == b'$' && rest.get(1).is_some_and(|&b| is_word(b)) {
            lexer.blank_to(at + 1);
            lexer.at += rest[1..].iter().take_while(|&&b| is_word(b)).count();
            return Step::Stay;
        }
    }
    if !quote.escape.is_empty() && rest.starts_with(&quote.escape) {
        let mut end = at + quote.escape.len() + 1;
        while lexer.source.get(end).is_some_and(|&b| b & 0xC0 == 0x80) {
            end += 1;
        }
        lexer.blank_to(end);
        return Step::Stay;
    }
    if rest.starts_with(&quote.close) {
        lexer.at += quote.close.len();
        return Step::Close;
    }
    if rest[0] == b'\n' && !quote.multiline {
        // Unterminated; do not let it swallow the file.
        return Step::Close;
    }
    lexer.blank_to(at + 1);
    Step::Stay
}

/// Ruby's `?"` character literals and `$'` globals, which open no string.
fn skip_character(lexer: &mut Lexer) -> bool {
    let rest = lexer.rest();
    let quote = matches!(rest.get(1), Some(b'"' | b'\'' | b'`' | b'#' | b'/'));
    let skip = match rest[0] {
        b'$' => quote,
        b'?' => quote && lexer.previous().is_none_or(|b| !is_word(b) && b != b')'),
        _ => false,
    };
    if skip {
        lexer.at += 2;
    }
    skip
}

fn skip_comment(lexer: &mut Lexer, dialect: Dialect) -> bool {
    let rest = lexer.rest();
    let line_start = lexer.at == 0 || lexer.source[lexer.at - 1] == b'\n';
    if dialect == Dialect::Ruby {
        if line_start && rest.starts_with(b"=begin") {
            let end = lexer.find(lexer.at, b"\n=end");
            let end = lexer.line_end(end + 1);
            lexer.blank_to(end);
            return true;
        }
        if line_start && rest.starts_with(b"__END__") {
            lexer.blank_to(lexer.source.len());
            return true;
        }
        if rest[0] == b'#' {
            let end = lexer.line_end(lexer.at);
            lexer.blank_to(end);
            return true;
        }
        return false;
    }
    if dialect.is_php() {
        if rest.starts_with(b"?>") && dialect == Dialect::Php {
            lexer.blank_to(lexer.at + 2);
            lexer.markup();
            return true;
        }
        // "#[" starts an attribute, not a comment.
        if rest.starts_with(b"//") || (rest[0] == b'#' && !rest.starts_with(b"#[")) {
            // A closing tag ends the comment before the line does.
            let end = lexer.line_end(lexer.at);
            lexer.blank_to(lexer.find_before(lexer.at, end, b"?>"));
            return true;
        }
    } else if rest.starts_with(b"//") {
        let end = lexer.line_end(lexer.at);
        lexer.blank_to(end);
        return true;
    }
    if rest.starts_with(b"/*") {
        lexer.block_comment(matches!(dialect, Dialect::Kotlin | Dialect::Swift));
        return true;
    }
    false
}

/// The names a piece of code mentions.
#[derive(Default, Debug)]
pub(super) struct References {
    /// Identifiers that are not member accesses, including qualified heads.
    pub names: HashSet<String>,
    /// Identifiers that follow a member access operator.
    pub members: HashSet<String>,
    /// Qualified names such as `A.B.C`. A leading empty segment marks a name
    /// written as fully qualified.
    pub chains: HashSet<Vec<String>>,
    /// Members of `names` that are followed by an argument list.
    pub calls: HashSet<String>,
}

/// Longer qualified names are cut; nothing real comes close.
const MAX_CHAIN: usize = 16;

fn identifier_at(code: &str, at: usize) -> &str {
    let rest = &code[at.min(code.len())..];
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let word = &rest[..end];
    if word.starts_with(|c: char| c.is_numeric()) {
        ""
    } else {
        word
    }
}

/// Collects the names in the output of [`code_only`].
pub(super) fn references(code: &str, dialect: Dialect) -> References {
    let separator = match dialect {
        Dialect::Php | Dialect::PhpTemplate => "\\",
        Dialect::Ruby => "::",
        _ => ".",
    };
    let members: &[&str] = match dialect {
        Dialect::Php | Dialect::PhpTemplate => &["->", "::"],
        Dialect::CSharp => &[".", "->"],
        _ => &["."],
    };
    let mut found = References::default();
    let mut at = 0;
    while let Some(c) = code[at..].chars().next() {
        if !(c.is_alphanumeric() || c == '_') {
            at += c.len_utf8();
            continue;
        }
        let first = identifier_at(code, at);
        if first.is_empty() {
            // A number, with any suffix.
            at += code[at..]
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(code.len() - at);
            continue;
        }
        let before = &code[..at];
        let qualified =
            before.ends_with(separator) && (dialect.is_php() || dialect == Dialect::Ruby);
        let trimmed = before.trim_end();
        let member =
            !qualified && !trimmed.ends_with("..") && members.iter().any(|m| trimmed.ends_with(m));
        // PHP variables and Ruby instance variables and symbols.
        let ignored = match dialect {
            Dialect::Php | Dialect::PhpTemplate => before.ends_with('$'),
            Dialect::Ruby => {
                before.ends_with(['@', '$']) || (before.ends_with(':') && !before.ends_with("::"))
            }
            _ => false,
        };

        let mut chain = Vec::new();
        if qualified {
            chain.push(String::new());
        }
        chain.push(first.to_string());
        at += first.len();
        while chain.len() < MAX_CHAIN && code[at..].starts_with(separator) {
            let next = identifier_at(code, at + separator.len());
            if next.is_empty() {
                break;
            }
            at += separator.len() + next.len();
            chain.push(next.to_string());
        }
        if ignored {
            continue;
        }

        let head = usize::from(qualified);
        let called = code[at..].trim_start().starts_with('(');
        if member {
            found.members.extend(chain.iter().skip(head).cloned());
            continue;
        }
        if !qualified {
            found.names.insert(chain[0].clone());
            if called && chain.len() == 1 {
                found.calls.insert(chain[0].clone());
            }
        }
        if chain.len() > 1 {
            if dialect != Dialect::Ruby && !dialect.is_php() {
                found.members.extend(chain.iter().skip(head + 1).cloned());
            }
            found.chains.insert(chain);
        }
    }
    found
}

/// A name in 8 bytes, to keep what is remembered about each file small.
pub(super) fn key(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

/// Whether a token of [`tokens`] is a name.
pub(super) fn is_name(token: &str) -> bool {
    token.starts_with(|c: char| c.is_alphabetic() || c == '_')
}

/// The words, numbers, punctuation, and line breaks of code whose comments and
/// literal text are already blank.
pub(super) fn tokens(code: &str) -> Vec<&str> {
    const PAIRS: [&str; 4] = [":=", "->", "::", "..."];
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(c) = code[at..].chars().next() {
        let rest = &code[at..];
        let length = if word(c) {
            // A number keeps its point, so that it is no member access.
            let number = c.is_numeric();
            rest.find(|c: char| !(word(c) || (number && c == '.')))
                .unwrap_or(rest.len())
        } else if c != '\n' && c.is_whitespace() {
            at += c.len_utf8();
            continue;
        } else {
            let pair = PAIRS.iter().find(|p| rest.starts_with(**p));
            pair.map_or(c.len_utf8(), |p| p.len())
        };
        found.push(&rest[..length]);
        at += length;
    }
    found
}

/// Blanks byte ranges of code already read, keeping line breaks.
pub(super) fn blank_ranges(code: &str, ranges: &[std::ops::Range<usize>]) -> String {
    let mut out = code.as_bytes().to_vec();
    for range in ranges {
        for byte in &mut out[range.clone()] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    /// Each of these made a lexer read the rest of the file from position after
    /// position.
    #[test]
    fn hostile_megabytes_are_read_in_linear_time() {
        const SIZE: usize = 1 << 20;
        let fill = |unit: &str| unit.repeat(SIZE / unit.len());
        let run = |unit: &str| unit.repeat(SIZE / 4 / unit.len());
        let cases = [
            // Each comment searched to the end of the file for "?>".
            (Dialect::Php, format!("<?php\n{}", fill("#\n"))),
            (Dialect::Php, format!("<?php\n{}", fill("//\n"))),
            (Dialect::PhpTemplate, fill("/**/ // ")),
            // Runs of prefixes with no quote after them.
            (Dialect::CSharp, fill("$")),
            (Dialect::CSharp, fill("@")),
            (Dialect::CSharp, fill("$@")),
            (Dialect::Swift, fill("#")),
            (Dialect::Swift, fill("\"")),
            // Raw string delimiters, and runs just too short to be them.
            (
                Dialect::CSharp,
                run("\"") + &format!("x {}", &run("\"")[1..]).repeat(3),
            ),
            (
                Dialect::CSharp,
                run("$") + "\"\"\"" + &format!("x {}", &run("{")[1..]).repeat(3),
            ),
            // Many heredocs ending on one line.
            (
                Dialect::Ruby,
                format!("{}\n{}", "<<~A ".repeat(50_000), "A ".repeat(200_000)),
            ),
            (Dialect::Ruby, fill("<<")),
            (Dialect::Ruby, format!("{}{}", run(" "), fill("/ "))),
            (Dialect::Kotlin, fill("\"${")),
            (Dialect::Java, fill("/*")),
        ];
        for (dialect, source) in cases {
            let started = Instant::now();
            references(&code_only(&source, dialect), dialect);
            let took = started.elapsed();
            assert!(
                took < Duration::from_secs(10),
                "{dialect:?} took {took:?} on {:.20}",
                source
            );
        }
    }

    #[test]
    fn skipping_delimiter_runs_keeps_their_meaning() {
        let code = code_only(
            "a = $$\"\"\"\"x \"\"\" { y {{B}} \"\"\"\"; C(); d = $@$; E();",
            Dialect::CSharp,
        );
        let names = references(&code, Dialect::CSharp).names;
        for name in ["B", "C", "E"] {
            assert!(names.contains(name), "{name} in {code:?}");
        }
        assert!(!names.contains("x") && !names.contains("y"), "{code:?}");

        let code = code_only("#if A\nlet s = #\"q \\#(B)\"#; C()", Dialect::Swift);
        let names = references(&code, Dialect::Swift).names;
        assert!(names.contains("B") && names.contains("C") && !names.contains("q"));

        let code = code_only("<?php\n# a ?> b <?php C(); // d\nE();", Dialect::Php);
        let names = references(&code, Dialect::Php).names;
        assert!(names.contains("C") && names.contains("E"), "{code:?}");
        assert!(!names.contains("b") && !names.contains("d"), "{code:?}");
    }
}
