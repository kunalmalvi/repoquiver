//! Signature and doc-comment shaping shared by every language.

const MAX_SIGNATURE_CHARS: usize = 180;
const MAX_DOC_CHARS: usize = 220;

/// How far back to look past decorator and attribute lines for a doc comment.
/// Bounded so that long runs of them cannot make a file quadratic.
const MAX_DECORATOR_LINES: usize = 200;

/// Truncates to `limit` characters, marking the cut with an ellipsis.
fn truncate(text: String, limit: usize) -> String {
    if text.chars().nth(limit).is_none() {
        return text;
    }
    let mut cut = crate::util::take_chars(&text, limit - 1).to_string();
    cut.push('…');
    cut
}

/// Collapses whitespace, drops a trailing block opener, and bounds the length.
pub(super) fn normalize_signature(raw: &str) -> String {
    // No more than is kept, with room for the openers dropped below: for
    // thousands of declarations on one line, reading all of each is slow.
    let enough = MAX_SIGNATURE_CHARS + 16;
    let mut joined = String::new();
    let mut length = 0;
    for word in raw.split_whitespace() {
        if !joined.is_empty() {
            joined.push(' ');
            length += 1;
        }
        joined.push_str(word);
        length += word.chars().count();
        if length > enough {
            break;
        }
    }
    let mut signature = joined.as_str();
    for opener in ["{", ":", "=>"] {
        signature = signature.strip_suffix(opener).unwrap_or(signature).trim();
    }
    truncate(signature.to_string(), MAX_SIGNATURE_CHARS)
}

/// The first summary lines of a doc comment, without comment markers.
pub(super) fn clean_doc_comment(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for line in raw.split('\n') {
        let mut text = line.trim();
        for prefix in ["/**", "/*"] {
            text = text.strip_prefix(prefix).unwrap_or(text);
        }
        text = text.strip_suffix("*/").unwrap_or(text);
        for prefix in ["///", "//", "*", "#"] {
            text = text.strip_prefix(prefix).unwrap_or(text);
        }
        let text = text.trim();
        if text.is_empty() {
            if parts.is_empty() {
                continue;
            }
            break;
        }
        if ["@param", "@return", "@throws"]
            .iter()
            .any(|tag| text.starts_with(tag))
        {
            break;
        }
        parts.push(text);
        if parts.len() >= 2 {
            break;
        }
    }
    truncate(parts.join(" "), MAX_DOC_CHARS)
}

/// The comment immediately above line `index` (0-based), looking past
/// decorators and attributes. `prefixes` are the line comment markers.
pub(super) fn leading_doc_comment(lines: &[&str], index: usize, prefixes: &[&str]) -> String {
    if index == 0 || index > lines.len() {
        return String::new();
    }
    let mut cursor = index;
    let mut skipped = 0;
    let last = loop {
        if cursor == 0 || skipped > MAX_DECORATOR_LINES {
            return String::new();
        }
        cursor -= 1;
        skipped += 1;
        let line = lines[cursor].trim();
        let decorator = line.starts_with('@')
            || line.starts_with("#[")
            || (line.starts_with('[') && line.ends_with(']'));
        if !decorator {
            break line;
        }
    };
    if last.ends_with("*/") {
        let mut start = cursor;
        while !lines[start].contains("/*") {
            if cursor - start > 25 || start == 0 {
                return String::new();
            }
            start -= 1;
        }
        return clean_doc_comment(&lines[start..=cursor].join("\n"));
    }
    let mut start = cursor + 1;
    for at in (0..=cursor).rev().take(12) {
        let line = lines[at].trim();
        if !prefixes.iter().any(|prefix| line.starts_with(prefix)) {
            break;
        }
        start = at;
    }
    if start > cursor {
        return String::new();
    }
    clean_doc_comment(&lines[start..=cursor].join("\n"))
}
