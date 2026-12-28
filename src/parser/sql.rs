//! SQL, read as tokens: the grammar loses whole files on T-SQL, on MySQL
//! `DELIMITER` blocks, and on trigger bodies. A small lexer keeps commented-out
//! and quoted statements from counting, and declarations are then read token by
//! token, so that they may be laid out over any number of lines.

use super::text::{leading_doc_comment, normalize_signature};
use super::tree::{symbol, Builder};
use crate::model::ParseResult;

/// Lines given to a statement whose end cannot be found.
const MAX_STATEMENT_LINES: usize = 80;

/// What may be declared, as written and as reported.
const KINDS: &[(&str, &str)] = &[
    ("TABLE", "table"),
    ("VIEW", "view"),
    ("FUNCTION", "function"),
    ("PROCEDURE", "procedure"),
    ("PROC", "procedure"),
    ("TRIGGER", "trigger"),
    ("INDEX", "index"),
    ("TYPE", "type"),
    ("DOMAIN", "domain"),
    ("SEQUENCE", "sequence"),
    ("SCHEMA", "schema"),
    ("SYNONYM", "synonym"),
    ("PACKAGE", "package"),
    ("EVENT", "event"),
];

/// Words that may stand between `CREATE` and the kind.
const MODIFIERS: &[&str] = &[
    "OR",
    "REPLACE",
    "ALTER",
    "TEMP",
    "TEMPORARY",
    "GLOBAL",
    "LOCAL",
    "UNLOGGED",
    "VOLATILE",
    "TRANSIENT",
    "EXTERNAL",
    "FOREIGN",
    "VIRTUAL",
    "MATERIALIZED",
    "SECURE",
    "RECURSIVE",
    "UNIQUE",
    "CLUSTERED",
    "NONCLUSTERED",
    "COLUMNSTORE",
    "FULLTEXT",
    "SPATIAL",
    "BITMAP",
    "CONSTRAINT",
    "EDITIONABLE",
    "NONEDITIONABLE",
    "FORCE",
    "NOFORCE",
    "DYNAMIC",
    "PUBLIC",
    "SQL",
    "SECURITY",
    "INVOKER",
];

/// Unquoted words that are never the name of what is declared.
const NOT_NAMES: &[&str] = &[
    "ON",
    "TO",
    "AS",
    "IS",
    "FOR",
    "FROM",
    "IN",
    "LIKE",
    "SELECT",
    "WHERE",
    "AUTHORIZATION",
];

/// Comments and string literals, and where statements end.
struct Lexed {
    /// Start and end offsets, in pairs, of comments and string literals.
    spans: Vec<u32>,
    /// Offsets of the semicolons that end statements.
    terminators: Vec<usize>,
}

/// Quoted identifiers and dollar-quoted bodies stay code.
fn lex(text: &str) -> Lexed {
    let bytes = text.as_bytes();
    let mut lexed = Lexed {
        spans: Vec::new(),
        terminators: Vec::new(),
    };
    // The delimiter of the open dollar-quoted body.
    let mut dollar: Option<&str> = None;
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        let start = at;
        // `#` followed by a space is a MySQL comment; `#name` is a T-SQL table.
        if rest.starts_with(b"--") || rest.starts_with(b"# ") {
            at += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        } else if rest.starts_with(b"/*") {
            let mut depth = 0;
            while at < bytes.len() {
                if bytes[at..].starts_with(b"/*") {
                    depth += 1;
                    at += 2;
                } else if bytes[at..].starts_with(b"*/") {
                    depth -= 1;
                    at += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    at += 1;
                }
            }
        } else if let Some(length) = string_length(rest) {
            at += length;
        } else {
            if matches!(rest[0], b'"' | b'`') {
                let close = rest[1..].iter().position(|&b| b == rest[0] || b == b'\n');
                at += close.map_or(1, |n| n + 2);
            } else if rest[0] == b'$' {
                let tag = rest[1..]
                    .iter()
                    .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                    .count();
                let delimiter = text.get(at..at + tag + 2).filter(|d| d.ends_with('$'));
                match delimiter {
                    Some(d) if dollar == Some(d) => dollar = None,
                    Some(d) if dollar.is_none() => dollar = Some(d),
                    _ => {}
                }
                at += delimiter.map_or(1, str::len);
            } else {
                if rest[0] == b';' && dollar.is_none() {
                    lexed.terminators.push(at);
                }
                at += 1;
            }
            continue;
        }
        lexed
            .spans
            .extend([start as u32, at.min(bytes.len()) as u32]);
    }
    lexed
}

/// The length of the string literal at the start of `text`. A quote that is
/// never closed is not one, so a stray apostrophe cannot hide the whole file.
fn string_length(text: &[u8]) -> Option<usize> {
    if text.first() != Some(&b'\'') {
        return None;
    }
    let mut at = 1;
    while at < text.len() {
        match text[at] {
            // `'C:\'` in standard SQL ends here; `'it\'s'` in MySQL does not.
            b'\\'
                if text.get(at + 1) == Some(&b'\'')
                    && matches!(text.get(at + 2), None | Some(b')' | b',' | b';' | b'\n')) =>
            {
                return Some(at + 2)
            }
            b'\\' => at += 2,
            b'\'' if text.get(at + 1) == Some(&b'\'') => at += 2,
            b'\'' => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

/// Whether `offset` falls inside one of the sorted spans.
pub(super) fn in_spans(spans: &[u32], offset: usize) -> bool {
    let pairs = spans.len() / 2;
    let (mut low, mut high) = (0, pairs);
    while low < high {
        let middle = (low + high) / 2;
        if spans[2 * middle + 1] as usize <= offset {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low < pairs && spans[2 * low] as usize <= offset
}

/// A word, a quoted identifier, a dollar quote, or one punctuation mark.
/// Comments and string literals yield no tokens.
struct Tokens<'a> {
    text: &'a str,
    /// Start and end offsets.
    at: Vec<(u32, u32)>,
    /// The offset at which each line starts.
    lines: Vec<usize>,
}

/// The length of the `$tag$` at the start of `text`.
fn dollar_quote(text: &[u8]) -> Option<usize> {
    if text.first() != Some(&b'$') {
        return None;
    }
    let tag = text[1..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
        .count();
    (text.get(tag + 1) == Some(&b'$')).then_some(tag + 2)
}

fn word_length(text: &[u8]) -> usize {
    let mut length = 0;
    while let Some(&byte) = text.get(length) {
        let part = byte.is_ascii_alphanumeric()
            || matches!(byte, b'_' | b'#' | b'@')
            || byte >= 0x80
            // `v$session` is one word; the `$$` of `END$$` is not part of it.
            || (byte == b'$' && text.get(length + 1) != Some(&b'$'));
        if !part {
            break;
        }
        length += 1;
    }
    length
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str, spans: &[u32]) -> Self {
        let bytes = text.as_bytes();
        let mut tokens = Tokens {
            text,
            at: Vec::new(),
            lines: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(at, _)| at + 1))
                .collect(),
        };
        let mut spans = spans.as_chunks::<2>().0.iter().peekable();
        let mut at = 0;
        while at < bytes.len() {
            if let Some(span) = spans.next_if(|span| span[0] as usize <= at) {
                at = at.max(span[1] as usize);
                continue;
            }
            let rest = &bytes[at..];
            if rest[0].is_ascii_whitespace() {
                at += 1;
                continue;
            }
            let close = match rest[0] {
                b'"' | b'`' => Some(rest[0]),
                b'[' => Some(b']'),
                _ => None,
            };
            let quoted = close.and_then(|close| {
                let end = rest[1..].iter().position(|&b| b == close || b == b'\n')?;
                (rest[end + 1] == close).then_some(end + 2)
            });
            let length = quoted
                .or_else(|| dollar_quote(rest))
                .unwrap_or_else(|| word_length(rest).max(1));
            tokens.at.push((at as u32, (at + length) as u32));
            at += length;
        }
        tokens
    }

    /// The text of a token, or nothing beyond the last one.
    fn get(&self, index: usize) -> &'a str {
        self.at.get(index).map_or("", |&(start, end)| {
            self.text.get(start as usize..end as usize).unwrap_or("")
        })
    }

    fn is(&self, index: usize, word: &str) -> bool {
        self.get(index).eq_ignore_ascii_case(word)
    }

    /// The line a token is on, counted from zero.
    fn line(&self, index: usize) -> usize {
        let start = self.at[index].0 as usize;
        self.lines.partition_point(|&at| at <= start) - 1
    }

    fn starts_line(&self, index: usize) -> bool {
        index == 0 || self.line(index - 1) < self.line(index)
    }

    /// Whether this is a `GO` or `/` line, which ends a batch.
    fn ends_batch(&self, index: usize) -> bool {
        (self.is(index, "GO") || self.get(index) == "/")
            && self.starts_line(index)
            && (index + 1 >= self.at.len() || self.starts_line(index + 1))
    }

    /// The kind and name declared by the `CREATE` at `create`, and the index
    /// of the last token of the name.
    fn declaration(&self, create: usize) -> Option<(&'static str, &'a str, usize)> {
        let known = |word: &str| {
            KINDS.iter().any(|(k, _)| word.eq_ignore_ascii_case(k))
                || MODIFIERS.iter().any(|m| word.eq_ignore_ascii_case(m))
        };
        let mut at = create + 1;
        let kind = loop {
            let word = self.get(at);
            if let Some((_, kind)) = KINDS.iter().find(|(k, _)| word.eq_ignore_ascii_case(k)) {
                break *kind;
            }
            if MODIFIERS.iter().any(|m| word.eq_ignore_ascii_case(m)) {
                at += 1;
            } else if self.is(at, "DEFINER") || self.is(at, "ALGORITHM") {
                // MySQL: skip `= user@host`, however it is quoted.
                at = (at + 1..at + 9).find(|&next| known(self.get(next)))?;
            } else {
                return None;
            }
        };
        at += 1;
        while ["BODY", "CONCURRENTLY", "IF", "NOT", "EXISTS"]
            .iter()
            .any(|word| self.is(at, word))
        {
            at += 1;
        }
        loop {
            // `${schema}.users` and `{{ schema }}.users`.
            if matches!(self.get(at), "$" | "{") {
                while !matches!(self.get(at), "}" | "") {
                    at += 1;
                }
                while self.get(at) == "}" {
                    at += 1;
                }
            }
            if self.get(at) != "." {
                if self.get(at + 1) != "." {
                    break;
                }
                at += 1;
            }
            while self.get(at) == "." {
                at += 1;
            }
        }
        let raw = self.get(at);
        let name = match raw.as_bytes() {
            [b'"' | b'`' | b'[', .., _] => &raw[1..raw.len() - 1],
            [first, ..]
                if (first.is_ascii_alphabetic() || *first == b'_' || *first >= 0x80)
                    && !NOT_NAMES.iter().any(|w| raw.eq_ignore_ascii_case(w)) =>
            {
                raw
            }
            _ => return None,
        };
        (!name.is_empty()).then_some((kind, name, at))
    }

    /// The last token of the `BEGIN ... END` block of a routine, looked for
    /// between `from` and `to`.
    fn block_end(&self, from: usize, to: usize) -> Option<usize> {
        let mut depth = 0usize;
        let mut at = from;
        while at < to {
            if self.is(at, "BEGIN") {
                let transaction = ["TRANSACTION", "TRAN", "WORK", ";"]
                    .iter()
                    .any(|word| self.is(at + 1, word));
                depth += usize::from(!transaction);
            } else if self.is(at, "CASE") {
                depth += usize::from(depth > 0);
            } else if self.is(at, "END")
                && depth > 0
                && !["IF", "LOOP", "WHILE", "REPEAT", "FOR"]
                    .iter()
                    .any(|word| self.is(at + 1, word))
            {
                depth -= 1;
                if self.is(at + 1, "CASE") {
                    at += 1;
                } else if depth == 0 && !(self.is(at + 1, "TRY") && self.is(at + 2, "BEGIN")) {
                    return Some(at);
                }
            }
            at += 1;
        }
        None
    }

    /// The last line, counted from one, of the statement whose name ends at
    /// `name`. `next` is the `CREATE` of the following declaration.
    fn end_line(
        &self,
        kind: &str,
        create: usize,
        name: usize,
        next: usize,
        terminators: &[usize],
    ) -> usize {
        let batch = (name + 1..next).find(|&at| self.ends_batch(at));
        let limit = batch.unwrap_or(next);
        // The last line before what follows.
        let before_limit = self.line(limit - 1) + 1;
        if kind == "package" {
            return before_limit;
        }
        let start = self.at[create].0 as usize;
        let terminator = terminators
            .get(terminators.partition_point(|&at| at < start))
            .map(|&at| self.lines.partition_point(|&line| line <= at));
        let routine = matches!(kind, "function" | "procedure" | "trigger" | "event");
        // A dollar-quoted body holds no terminators, so the next one ends it.
        let dollar = (name + 1..limit)
            .take_while(|&at| self.get(at) != ";")
            .any(|at| dollar_quote(self.get(at).as_bytes()).is_some());
        if routine && !dollar {
            if let Some(end) = self.block_end(name + 1, limit) {
                return self.line(end) + 1;
            }
        }
        match terminator {
            Some(line) if line <= before_limit => line,
            _ if batch.is_some() => before_limit,
            _ => before_limit.min(self.line(create) + MAX_STATEMENT_LINES),
        }
    }
}

pub(super) fn parse(path: &str, text: &str) -> ParseResult {
    let mut out = Builder::new(path, "sql");
    let lexed = lex(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let tokens = Tokens::new(text, &lexed.spans);

    let declarations: Vec<_> = (0..tokens.at.len())
        .filter(|&at| {
            tokens.is(at, "CREATE")
                && (tokens.starts_line(at) || matches!(tokens.get(at - 1), ";" | "BEGIN"))
        })
        .filter_map(|at| Some((at, tokens.declaration(at)?)))
        .collect();

    for (position, &(create, (kind, name, last))) in declarations.iter().enumerate() {
        let next = declarations
            .get(position + 1)
            .map_or(tokens.at.len(), |&(at, _)| at);
        let first_line = tokens.line(create);
        let end = tokens.end_line(kind, create, last, next, &lexed.terminators);
        // From `CREATE` to the end of the line that holds the name.
        let from = tokens.at[create].0 as usize;
        let to = tokens
            .lines
            .get(tokens.line(last) + 1)
            .map_or(text.len(), |&at| at - 1);
        let signature = normalize_signature(&text[from..to]);
        let doc = leading_doc_comment(&lines, first_line, &["--"]);
        let entry = symbol(name, kind, None, true, signature, doc);
        out.push(entry, first_line + 1, end.max(first_line + 1));
        out.push_export(name);
    }
    out.result.lexed = true;
    out.result.non_code = lexed.spans;
    out.result
}
