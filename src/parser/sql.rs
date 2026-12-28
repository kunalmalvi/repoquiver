//! SQL, read line by line: the grammar loses whole files on T-SQL, on MySQL
//! `DELIMITER` blocks, and on trigger bodies. A small lexer keeps commented-out
//! and quoted statements from counting.

use std::sync::LazyLock;

use regex::Regex;

use super::text::{leading_doc_comment, normalize_signature};
use super::tree::{symbol, Builder};
use crate::model::ParseResult;

/// Lines searched for the end of a statement that has no semicolon.
const MAX_STATEMENT_LINES: usize = 80;

static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i-u)^CREATE\s+(?:OR\s+(?:REPLACE|ALTER)\s+)?(?:TEMP(?:ORARY)?\s+)?"#,
        r#"(?:MATERIALIZED\s+)?(?:UNIQUE\s+)?"#,
        r#"(TABLE|VIEW|FUNCTION|PROCEDURE|INDEX|TYPE|TRIGGER)\s+(?:IF\s+NOT\s+EXISTS\s+)?"#,
        r#"(?:(?:[A-Za-z_]\w*|"\w*"|`\w*`|\[\w*\])\.)*["'`\[]?([A-Za-z_]\w*)["'`\]]?"#,
    ))
    .expect("valid pattern")
});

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

pub(super) fn parse(path: &str, text: &str) -> ParseResult {
    let mut out = Builder::new(path, "sql");
    let lexed = lex(text);
    let lines: Vec<&str> = text.split('\n').collect();
    let mut starts = Vec::with_capacity(lines.len());
    let mut offset = 0;
    for line in &lines {
        starts.push(offset);
        offset += line.len() + 1;
    }
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let start = starts[index] + (line.len() - line.trim_start().len());
        if in_spans(&lexed.spans, start) {
            continue;
        }
        let Some(found) = DECLARATION.captures(trimmed) else {
            continue;
        };
        let kind = found[1].to_ascii_lowercase();
        let name = &found[2];
        let end = lexed
            .terminators
            .get(lexed.terminators.partition_point(|&at| at < start))
            .map(|&at| starts.partition_point(|&s| s <= at))
            .unwrap_or_else(|| lines.len().min(index + MAX_STATEMENT_LINES));
        let doc = leading_doc_comment(&lines, index, &["--"]);
        let entry = symbol(name, &kind, None, true, normalize_signature(trimmed), doc);
        out.push(entry, index + 1, end);
        out.push_export(name);
    }
    out.result.lexed = true;
    out.result.non_code = lexed.spans;
    out.result
}
