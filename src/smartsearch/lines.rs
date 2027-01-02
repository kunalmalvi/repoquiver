//! Line-level reading of source code, shared by the detectors.

/// Whether `#` begins a line comment for `path`. Unknown paths return `true`
/// (with preprocessor/attribute guards such as `#[` and `#include` preserved).
pub(super) fn uses_hash_comments(path: &str) -> bool {
    let ext = crate::util::ext(path);
    if ext.is_empty() {
        return true;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        ".py" | ".rb" | ".php" | ".sh" | ".bash" | ".zsh" | ".yml" | ".yaml" | ".toml" | ".sql"
    )
}

fn is_preprocessor_or_attr(trimmed: &str) -> bool {
    trimmed.starts_with("#[")
        || trimmed.starts_with("#![")
        || [
            "#include",
            "#define",
            "#undef",
            "#if",
            "#ifdef",
            "#ifndef",
            "#elif",
            "#else",
            "#endif",
            "#pragma",
            "#error",
            "#region",
            "#endregion",
        ]
        .iter()
        .any(|dir| {
            trimmed
                .strip_prefix(dir)
                .is_some_and(|rest| rest.is_empty() || !rest.as_bytes()[0].is_ascii_alphanumeric())
        })
}

/// Whether a trimmed line holds only comment, and whether a block comment is
/// still open after it.
pub(super) fn classify_comment_line_for(
    trimmed: &str,
    in_block: bool,
    hash_comments: bool,
) -> (bool, bool) {
    if trimmed.is_empty() {
        return (false, in_block);
    }
    if in_block {
        return match trimmed.split_once("*/") {
            Some((_, rest)) => (rest.trim().is_empty(), false),
            None => (true, true),
        };
    }
    if trimmed.starts_with("//") || trimmed.starts_with("--") {
        return (true, false);
    }
    if hash_comments && trimmed.starts_with('#') && !is_preprocessor_or_attr(trimmed) {
        return (true, false);
    }
    if let Some(body) = trimmed.strip_prefix("/*") {
        return match body.split_once("*/") {
            Some((_, rest)) => (rest.trim().is_empty(), false),
            None => (true, true),
        };
    }
    // Only treat stray JSDoc continuation lines (`* ...` or bare `*`) as comments,
    // never pointer dereferences like `*ptr = val;`.
    (trimmed == "*" || trimmed.starts_with("* "), false)
}

/// The line without string literals and without comments (`//`, inline `/* */`,
/// and `#` when applicable).
pub(super) fn strip_strings_and_comment(line: &str) -> String {
    strip_strings_and_comment_for(line, true)
}

/// Language-aware [`strip_strings_and_comment`].
pub(super) fn strip_strings_and_comment_for(line: &str, hash_comments: bool) -> String {
    let bytes = line.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut quote = None;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'/' if bytes.get(index + 1) == Some(&b'/') => break,
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                // Skip inline /* ... */ comment, or stop at end of line if unclosed.
                if let Some(rel) = line[index + 2..].find("*/") {
                    result.push(b' ');
                    index += 2 + rel + 2;
                    continue;
                }
                break;
            }
            b'#' if hash_comments && !is_preprocessor_or_attr(line[index..].trim_start()) => {
                break;
            }
            // Rust lifetimes (`'a`, `'static`, `'_`) are not single-quoted strings.
            b'\'' if is_rust_lifetime(bytes, index) => {
                result.push(byte);
            }
            b'"' | b'\'' | b'`' => quote = Some(byte),
            _ => result.push(byte),
        }
        index += 1;
    }
    // Only ASCII bytes and whole literals are removed, so this stays UTF-8.
    String::from_utf8_lossy(&result).into_owned()
}

fn is_rust_lifetime(bytes: &[u8], index: usize) -> bool {
    let prev = index.checked_sub(1).map(|i| bytes[i]);
    let next = bytes.get(index + 1).copied();
    let after = bytes.get(index + 2).copied();
    let starts_ident = next.is_some_and(|b| b.is_ascii_alphabetic() || b == b'_');
    // `'x'` is a char literal (closing quote right after 1 char), not a lifetime.
    starts_ident
        && after != Some(b'\'')
        && matches!(prev, Some(b'<' | b'&' | b',' | b'(' | b'+' | b':'))
}

/// The number of opening and closing braces outside strings and comments.
pub(super) fn brace_delta(line: &str) -> (usize, usize) {
    brace_delta_for(line, true)
}

pub(super) fn brace_delta_for(line: &str, hash_comments: bool) -> (usize, usize) {
    let code = strip_strings_and_comment_for(line, hash_comments);
    (code.matches('{').count(), code.matches('}').count())
}

/// The width in bytes of the leading spaces and tabs.
pub(super) fn indentation(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

pub(super) fn is_python_function(trimmed: &str) -> bool {
    trimmed.starts_with("def ") || trimmed.starts_with("async def ")
}

pub(super) fn is_brace_function(trimmed: &str) -> bool {
    const KEYWORDS: [&str; 8] = [
        "func ",
        "function ",
        "fn ",
        "async function ",
        "export function ",
        "export async function ",
        "pub fn ",
        "pub async fn ",
    ];
    if trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with('*') {
        return false;
    }
    if KEYWORDS.iter().any(|keyword| trimmed.starts_with(keyword)) {
        return true;
    }
    // "=" before "(" is a field initializer, not a method.
    ["public ", "private ", "protected "]
        .iter()
        .any(|modifier| trimmed.starts_with(modifier))
        && trimmed
            .split_once('(')
            .is_some_and(|(head, _)| !head.contains('='))
}

/// The line after the Python function starting at `start`: the next line that
/// is indented no further than its `def`.
pub(super) fn python_body_end(lines: &[&str], start: usize) -> usize {
    let base = indentation(lines[start]);
    let mut end = start + 1;
    while end < lines.len() {
        let candidate = lines[end].trim();
        if !candidate.is_empty() && !candidate.starts_with('#') && indentation(lines[end]) <= base {
            break;
        }
        end += 1;
    }
    end
}

/// Whether some line is indented `levels` deep, a tab or two spaces a level:
/// code that is laid out cannot nest that far without one, which spares
/// parsing the rest.
pub(super) fn indented_to(lines: &[&str], levels: usize) -> bool {
    lines.iter().any(|line| {
        let width: usize = line.as_bytes()[..indentation(line)]
            .iter()
            .map(|&b| if b == b'\t' { 2 } else { 1 })
            .sum();
        width >= levels * 2 && !line.trim().is_empty()
    })
}

/// The first line of each block nested at least `threshold` braces deep, with
/// the depth reached there.
pub(super) fn detect_deep_nesting(lines: &[&str], threshold: usize) -> Vec<(usize, usize)> {
    detect_deep_nesting_for(lines, threshold, true)
}

pub(super) fn detect_deep_nesting_for(
    lines: &[&str],
    threshold: usize,
    hash_comments: bool,
) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    let mut depth = 0usize;
    let mut reported = false;
    let mut in_block = false;
    for (index, line) in lines.iter().enumerate() {
        let (is_comment, next_block) =
            classify_comment_line_for(line.trim(), in_block, hash_comments);
        in_block = next_block;
        if is_comment {
            continue;
        }
        let (open, close) = brace_delta_for(line, hash_comments);
        depth = (depth + open).saturating_sub(close);
        if depth >= threshold && !reported && open > 0 {
            hits.push((index + 1, depth));
            reported = true;
        }
        if depth + 1 < threshold {
            reported = false;
        }
    }
    hits
}
