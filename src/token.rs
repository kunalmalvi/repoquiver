//! Token estimates and the comment/whitespace compression used to fit text into
//! a budget.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use regex::Regex;
use sha2::{Digest, Sha256};

/// Remembers content it has already returned.
pub struct TokenOptimizer {
    seen: Mutex<HashSet<[u8; 32]>>,
    dedup: bool,
}

impl TokenOptimizer {
    pub fn new(enable_dedup: bool) -> Self {
        Self {
            seen: Mutex::default(),
            dedup: enable_dedup,
        }
    }

    /// Returns `("", true)` for content seen before, when deduplication is on.
    pub fn deduplicate<'a>(&self, content: &'a str) -> (&'a str, bool) {
        if !self.dedup {
            return (content, false);
        }
        let hash = Sha256::digest(content.as_bytes()).into();
        if self
            .seen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(hash)
        {
            (content, false)
        } else {
            ("", true)
        }
    }

    pub fn reset(&self) {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContextItem {
    pub file_path: String,
    pub content: String,
    pub kind: String,
    pub priority: i64,
}

#[derive(Clone, Copy, Default)]
pub struct CodeCompressor;

impl CodeCompressor {
    pub fn new() -> Self {
        Self
    }

    /// Removes low-value whitespace (and, above "low", some comments) while
    /// preserving code structure. Levels are "low", "medium" (the default) and
    /// "high".
    pub fn compress(&self, content: &str, level: &str) -> String {
        let level = level.trim().to_lowercase();
        let level = if level.is_empty() { "medium" } else { &level };
        let mut result: Vec<String> = Vec::new();
        let mut previous_blank = false;
        let mut scanner = CommentScanner {
            hash: uses_hash_comments(content),
            ..Default::default()
        };

        for line in content.replace("\r\n", "\n").split('\n') {
            let line = line.trim_end_matches([' ', '\t']);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                if !previous_blank {
                    result.push(String::new());
                    previous_blank = true;
                }
                continue;
            }
            previous_blank = false;

            let (comment, rest) = scanner.scan(trimmed);
            if level == "high" && comment && !is_directive(trimmed) {
                if !rest.is_empty() {
                    // A block comment closed mid-line: keep the code after it.
                    let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
                    result.push(format!("{indent}{rest}"));
                }
                continue;
            }
            if level != "low" && is_decorative_comment(trimmed, comment) {
                continue;
            }
            result.push(line.to_string());
        }

        while result.last().is_some_and(String::is_empty) {
            result.pop();
        }
        result.join("\n")
    }

    /// About four characters per token. Real tokenizers vary; this is
    /// deterministic and good enough for budgeting.
    pub fn estimate_tokens(&self, text: &str) -> usize {
        text.chars().count().div_ceil(4)
    }

    /// The items that fit the budget, highest priority first.
    pub fn optimize_context(&self, items: &[ContextItem], max_tokens: usize) -> Vec<ContextItem> {
        if max_tokens == 0 {
            return Vec::new();
        }
        let mut ordered: Vec<&ContextItem> = items.iter().collect();
        ordered.sort_by_key(|item| Reverse(item.priority));

        let mut total = 0;
        ordered
            .into_iter()
            .filter(|item| {
                let tokens = self.estimate_tokens(&item.content);
                let fits = tokens == 0 || tokens <= max_tokens - total;
                if fits {
                    total += tokens;
                }
                fits
            })
            .cloned()
            .collect()
    }

    /// Compresses text and enforces the token budget.
    pub fn optimize_text(&self, content: &str, max_tokens: usize, level: &str) -> String {
        self.truncate_to_tokens(&self.compress(content, level), max_tokens)
    }

    /// A prefix that fits within `max_tokens`.
    pub fn truncate_to_tokens(&self, content: &str, max_tokens: usize) -> String {
        if max_tokens == 0 {
            return String::new();
        }
        if self.estimate_tokens(content) <= max_tokens {
            return content.to_string();
        }
        let max_chars = max_tokens.saturating_mul(4);
        let Some((end, _)) = content.char_indices().nth(max_chars) else {
            return content.to_string();
        };
        let mut truncated = &content[..end];
        // Prefer a line boundary when it does not discard too much. (The byte
        // offset is compared with a character count, as it always has been.)
        if let Some(newline) = truncated.rfind('\n') {
            if newline >= max_chars.saturating_mul(3) / 4 {
                truncated = &truncated[..newline];
            }
        }
        truncated.to_string()
    }
}

// In Go's syntax `\s`, `\w` and `\b` are ASCII and `\s` has no vertical tab, so
// whitespace is spelled out as `[\t\n\f\r ]` below.
static HASH_SHEBANG: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^#!.*(?-u:\b)(python[0-9.]*|ruby|perl|sh|bash|zsh)(?-u:\b)"));

/// Lines typical of Python, Ruby, and shell.
static HASH_SYNTAX: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?m)^[\t\n\f\r ]*(",
        r"def [0-9A-Za-z_.]+[?!]?[\t\n\f\r ]*(\(.*)?:?[\t\n\f\r ]*$",
        r"|class (?-u:\w)+(\(.*\))?:[\t\n\f\r ]*$",
        r"|from [0-9A-Za-z_.]+ import ",
        r"|import [0-9A-Za-z_.]+([\t\n\f\r ]+as (?-u:\w)+)?[\t\n\f\r ]*$",
        r"|elif .*:[\t\n\f\r ]*$",
        r"|(fi|esac|done|end)[\t\n\f\r ]*$)",
    ))
});

/// Lines that rule those languages out: C-like code or Markdown fences.
static OTHER_SYNTAX: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"(?m)^[\t\n\f\r ]*(#(include|define|ifdef|ifndef|if|endif|pragma)(?-u:\b)|//|/\*|```)",
        r"|;[\t\n\f\r ]*$",
        r"|^[\t\n\f\r ]*(func|fn|function|struct|impl|public|private)(?-u:\b).*\{[\t\n\f\r ]*$",
    ))
});

fn regex(pattern: &str) -> Regex {
    // The patterns are constants, covered by the tests.
    Regex::new(pattern).expect("valid pattern")
}

/// Guesses whether "#" starts a comment. There is no file name to go by, so "#"
/// lines are kept unless the text clearly looks like Python, Ruby, or shell: C
/// directives and Markdown headings must survive.
fn uses_hash_comments(content: &str) -> bool {
    HASH_SHEBANG.is_match(content)
        || (HASH_SYNTAX.is_match(content) && !OTHER_SYNTAX.is_match(content))
}

/// Tracks the block comments and Python strings that decide whether a line is a
/// comment.
#[derive(Default)]
struct CommentScanner {
    hash: bool,
    in_block: bool,
    /// The block began on its own line, so all of it can go.
    strip: bool,
    /// The open triple-quoted string.
    triple: Option<&'static str>,
}

impl CommentScanner {
    /// Whether a trimmed, non-blank line is a removable comment, and the code
    /// that follows the end of a removed block comment on the same line.
    fn scan<'a>(&mut self, trimmed: &'a str) -> (bool, &'a str) {
        if self.hash {
            if self.triple.is_none() && (trimmed.starts_with('#') || trimmed.starts_with("//")) {
                return (true, "");
            }
            for quote in ["\"\"\"", "'''"] {
                if self.triple.is_none_or(|open| open == quote)
                    && trimmed.matches(quote).count() % 2 == 1
                {
                    self.triple = match self.triple {
                        None => Some(quote),
                        Some(_) => None,
                    };
                }
            }
            return (false, "");
        }
        if self.in_block {
            let Some((_, after)) = trimmed.split_once("*/") else {
                return (self.strip, "");
            };
            self.in_block = false;
            let rest = after.trim();
            self.open_block(rest);
            return if self.strip {
                (true, rest)
            } else {
                (false, "")
            };
        }
        if trimmed.starts_with("//") {
            return (true, "");
        }
        if let Some(body) = trimmed.strip_prefix("/*") {
            let Some((_, after)) = body.split_once("*/") else {
                (self.in_block, self.strip) = (true, true);
                return (true, "");
            };
            let after = after.trim();
            if after.is_empty() {
                return (true, "");
            }
            self.open_block(after);
            return (false, "");
        }
        self.open_block(trimmed);
        (false, "")
    }

    /// Notes a block comment left open by a line of code; its following lines
    /// must be kept, or the code line would start an unterminated comment.
    fn open_block(&mut self, code: &str) {
        let code = code.as_bytes();
        let mut quote = None;
        let mut index = 0;
        while index < code.len() {
            let c = code[index];
            if let Some(open) = quote {
                if c == b'\\' {
                    index += 1;
                } else if c == open {
                    quote = None;
                }
            } else if matches!(c, b'"' | b'\'' | b'`') {
                quote = Some(c);
            } else if code[index..].starts_with(b"//") {
                return;
            } else if code[index..].starts_with(b"/*") {
                let Some(end) = code[index + 2..].windows(2).position(|w| w == b"*/") else {
                    (self.in_block, self.strip) = (true, false);
                    return;
                };
                index += end + 3;
            }
            index += 1;
        }
    }
}

/// Comment-like lines that change how code builds or runs.
fn is_directive(trimmed: &str) -> bool {
    [
        "#!",
        "//go:",
        "//line ",
        "# -",
        "# coding:",
        "//export ",
        "#[",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix))
}

fn is_decorative_comment(trimmed: &str, comment: bool) -> bool {
    let empty = trimmed
        .trim_matches(['/', '#', '*', '=', '-', '_', ' '])
        .trim()
        .is_empty();
    // A bare "#----" separator is safe to drop in any language.
    if is_directive(trimmed) || (!comment && (!empty || !trimmed.starts_with('#'))) {
        return false;
    }
    // Removing only one delimiter of a block comment would break the code.
    if trimmed.starts_with("/*") != trimmed.contains("*/") {
        return false;
    }
    empty
        || ["=====", "-----", "*****"]
            .iter()
            .any(|rule| trimmed.contains(rule))
}

#[cfg(test)]
mod tests;
