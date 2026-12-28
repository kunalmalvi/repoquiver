//! The previous release's line-by-line Rust reader, still used for macro bodies
//! that are not plain Rust, such as `cfg_if!` and `bitflags!`, so they read
//! the same as before.

use std::sync::LazyLock;

use regex::Regex;

use super::recover::merge;
use super::rust::{expand_use, outside_inline_mods};
use super::text::{leading_doc_comment, normalize_signature};
use super::tree::{symbol, Builder};

/// How many unclosed blocks are followed, which bounds the work on broken input.
const MAX_OPEN_BLOCKS: usize = 256;
/// How far a `use` declaration may run to its semicolon.
const MAX_USE_LINES: usize = 200;
/// How long a block may take to open after its declaration.
const MAX_LINES_TO_BRACE: usize = 8;

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($text).expect("valid pattern"));
    };
}

// `\s` and `\w` are ASCII, as they were.
pattern!(
    USE_START,
    r"^(?:pub(?:\([^)]*\))?[\t\n\f\r ]+)?use[\t\n\f\r ]"
);
pattern!(
    USE,
    r"^(?:pub(?:\([^)]*\))?[\t\n\f\r ]+)?use[\t\n\f\r ]+([^;]+);"
);
pattern!(
    MOD,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?mod[\t\n\f\r ]+([a-zA-Z0-9_]+)"
);
pattern!(
    STRUCT,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?struct[\t\n\f\r ]+([0-9A-Za-z_]+)"
);
pattern!(
    ENUM,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?enum[\t\n\f\r ]+([0-9A-Za-z_]+)"
);
pattern!(
    TRAIT,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?(?:unsafe[\t\n\f\r ]+)?trait[\t\n\f\r ]+([0-9A-Za-z_]+)"
);
pattern!(
    TYPE,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?type[\t\n\f\r ]+([0-9A-Za-z_]+)"
);
// Runs on a line whose generics have been stripped.
pattern!(
    IMPL,
    concat!(
        r"^(?:unsafe[\t\n\f\r ]+)?impl[\t\n\f\r ]+",
        r"(?:!?[A-Za-z0-9_:]+[\t\n\f\r ]+for[\t\n\f\r ]+)?",
        r"(?:&[\t\n\f\r ]*(?:'[0-9A-Za-z_]+[\t\n\f\r ]+)?(?:mut[\t\n\f\r ]+)?)?",
        r"(?:dyn[\t\n\f\r ]+)?(?:[A-Za-z0-9_]+[\t\n\f\r ]*::[\t\n\f\r ]*)*([A-Za-z0-9_]+)",
    )
);
pattern!(
    FN,
    concat!(
        r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?(?:const[\t\n\f\r ]+)?(?:async[\t\n\f\r ]+)?",
        r#"(?:unsafe[\t\n\f\r ]+)?(?:extern[\t\n\f\r ]+"[^"]*"[\t\n\f\r ]+)?"#,
        r"fn[\t\n\f\r ]+([0-9A-Za-z_]+)",
    )
);
pattern!(
    CONST,
    r"^(pub(?:\([^)]*\))?[\t\n\f\r ]+)?(?:const|static)[\t\n\f\r ]+([0-9A-Za-z_]+)"
);

/// A declaration whose block has not closed yet.
struct Open {
    symbol: usize,
    depth: i64,
    seen: bool,
}

/// The previous release preferred the line reading of a broken file when it
/// found more; here what it alone found is then added.
pub(super) fn add_to_broken(text: &str, out: &mut Builder) {
    let mut found = out.empty();
    parse(text, &mut found);
    if found.result.symbols.len() > out.result.symbols.len() {
        merge(found, Vec::new(), out);
    }
}

/// Adds what the lines of `text` declare, numbering them from 1.
pub(super) fn parse(text: &str, out: &mut Builder) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut depth = 0i64;
    let mut impls: Vec<(String, i64)> = Vec::new();
    // The brace depth of each enclosing `mod x {`.
    let mut inline_mods: Vec<i64> = Vec::new();
    let mut open: Vec<Open> = Vec::new();

    for (index, raw) in lines.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with("#[")
            || trimmed.starts_with("#![")
        {
            continue;
        }
        let number = index + 1;

        if USE_START.is_match(trimmed) {
            let statement = use_statement(&lines, index);
            if let Some(found) = USE.captures(&statement) {
                for path in expand_use(&found[1]) {
                    out.add_import(&outside_inline_mods(&path, inline_mods.len()));
                }
            }
        }
        if let Some(found) = MOD.captures(trimmed) {
            // Only `mod x;` names another file; `mod x {` is inline.
            let rest = &trimmed[found[0].len()..];
            if rest.trim_start().starts_with(';') {
                out.add_import(&format!("mod:{}", &found[2]));
            } else {
                inline_mods.push(depth);
            }
            if found.get(1).is_some() {
                out.add_export(&found[2]);
            }
        }

        // Borrowed: copying a long name for every line would be quadratic.
        let current = impls
            .last()
            .filter(|&&(_, at)| depth == at + 1)
            .map_or("", |(target, _)| target.as_str());

        let mut added = None;
        let header = if trimmed.starts_with("impl") || trimmed.starts_with("unsafe impl") {
            strip_generics(trimmed)
        } else {
            Default::default()
        };
        if let Some(found) = IMPL.captures(&header) {
            impls.push((found[1].to_string(), depth));
        } else if let Some((pattern, kind)) = [
            (&STRUCT, "struct"),
            (&ENUM, "enum"),
            (&TRAIT, "trait"),
            (&TYPE, "type"),
            (&FN, "function"),
            (&CONST, "constant"),
        ]
        .into_iter()
        .find(|(pattern, _)| pattern.is_match(trimmed))
        {
            if let Some(found) = pattern.captures(trimmed) {
                let exported = found.get(1).is_some();
                let name = &found[2];
                let (kind, parent) = match kind {
                    "function" if !current.is_empty() => ("method", current),
                    "function" | "type" | "constant" => (kind, current),
                    _ => (kind, ""),
                };
                let signature = if matches!(kind, "type" | "constant") {
                    trimmed.to_string()
                } else {
                    header_signature(&lines, index)
                };
                let doc = leading_doc_comment(&lines, index, &["///", "//"]);
                let entry = symbol(
                    name,
                    kind,
                    Some(parent),
                    exported,
                    normalize_signature(&signature),
                    doc,
                );
                out.push(entry, number, number);
                if exported && parent.is_empty() {
                    out.add_export(name);
                }
                if !matches!(kind, "type" | "constant") {
                    added = Some(out.result.symbols.len() - 1);
                }
            }
        }

        let base = depth;
        let (opens, closes) = count_braces(trimmed);
        if let Some(symbol) = added.filter(|_| !trimmed.ends_with(';')) {
            let room = open.len() < MAX_OPEN_BLOCKS;
            if room && (opens > closes || (opens == 0 && closes == 0)) {
                open.push(Open {
                    symbol,
                    depth: base,
                    seen: opens > closes,
                });
            }
        }
        depth = (depth + opens - closes).max(0);
        open.retain_mut(|block| {
            block.seen |= depth > block.depth;
            let location = &mut out.result.symbols[block.symbol].location;
            if block.seen && depth <= block.depth {
                location.end_line = number;
                return false;
            }
            block.seen || number - location.line <= MAX_LINES_TO_BRACE
        });
        while closes > 0 && impls.last().is_some_and(|&(_, at)| depth <= at) {
            impls.pop();
        }
        while closes > 0 && inline_mods.last().is_some_and(|&at| depth <= at) {
            inline_mods.pop();
        }
    }
    for block in open.iter().filter(|b| b.seen) {
        out.result.symbols[block.symbol].location.end_line = lines.len();
    }
}

/// The declaration's lines up to its body or semicolon, at most five.
fn header_signature(lines: &[&str], start: usize) -> String {
    let mut parts = Vec::new();
    for line in lines.iter().skip(start).take(5) {
        let line = line.trim();
        if let Some((before, _)) = line.split_once('{') {
            parts.push(before.trim());
            break;
        }
        parts.push(line);
        if line.ends_with(';') {
            break;
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join(" ")
}

/// The line at `index`, joined with the following ones up to the semicolon of
/// its `use` declaration.
fn use_statement(lines: &[&str], index: usize) -> String {
    let code = |line: &str| line.split("//").next().unwrap_or(line).trim().to_string();
    let mut statement = code(lines[index]);
    for line in lines.iter().skip(index + 1).take(MAX_USE_LINES - 1) {
        if statement.contains(';') {
            break;
        }
        statement.push(' ');
        statement.push_str(&code(line));
    }
    statement
}

/// Replaces `<…>` groups, including nested ones, with a space so
/// `impl<T: Into<String>> Wrapper<T>` reads as `impl Wrapper`.
fn strip_generics(line: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    let mut previous = ' ';
    for c in line.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 && previous != '-' => {
                depth -= 1;
                if depth == 0 {
                    out.push(' ');
                }
            }
            _ if depth == 0 => out.push(c),
            _ => {}
        }
        previous = c;
    }
    out
}

/// Braces opened and closed outside strings, char literals, and comments.
fn count_braces(line: &str) -> (i64, i64) {
    let bytes = line.as_bytes();
    let (mut opens, mut closes) = (0, 0);
    let mut in_string = false;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if in_string {
            match byte {
                b'\\' => at += 1,
                b'"' => in_string = false,
                _ => {}
            }
            at += 1;
            continue;
        }
        if let Some((opener, closer)) = raw_string(bytes, at) {
            let from = at + opener;
            let Some(found) = line.get(from..).and_then(|rest| rest.find(&closer)) else {
                break;
            };
            at = from + found + closer.len();
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'\'' => {
                if let Some(end) = char_end(line, at) {
                    at = end;
                    continue;
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => break,
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                let Some(found) = line.get(at + 2..).and_then(|rest| rest.find("*/")) else {
                    break;
                };
                at += found + 4;
                continue;
            }
            b'{' => opens += 1,
            b'}' => closes += 1,
            _ => {}
        }
        at += 1;
    }
    (opens, closes)
}

/// The opener length and closing delimiter of a raw string starting at `start`.
fn raw_string(bytes: &[u8], start: usize) -> Option<(usize, String)> {
    let word = |b: u8| b == b'_' || b.is_ascii_alphanumeric() || b >= 0x80;
    let mut at = start + usize::from(bytes.get(start) == Some(&b'b'));
    if bytes.get(at) != Some(&b'r') || start > 0 && word(bytes[start - 1]) {
        return None;
    }
    at += 1;
    let hashes = bytes[at..].iter().take_while(|&&b| b == b'#').count();
    at += hashes;
    (bytes.get(at) == Some(&b'"')).then(|| (at + 1 - start, format!("\"{}", "#".repeat(hashes))))
}

/// The end of the char literal at `start`; `None` for a lifetime or label.
fn char_end(line: &str, start: usize) -> Option<usize> {
    let rest = line.get(start + 1..)?;
    if rest.starts_with('\\') {
        let found = rest.as_bytes().get(2..)?.iter().position(|&b| b == b'\'')?;
        return (rest.len() > 2).then_some(start + found + 4);
    }
    let size = rest.chars().next()?.len_utf8();
    (rest.as_bytes().get(size) == Some(&b'\'')).then_some(start + size + 2)
}
