//! Findings that need more than a pattern on one line: what a file imports,
//! where a call's arguments end, and whether a block is empty.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use super::re2;

/// How many lines, and bytes, one call's arguments may span.
const MAX_CALL_LINES: usize = 20;
const MAX_CALL_BYTES: usize = 4000;

macro_rules! patterns {
    ($($name:ident = $pattern:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| re2($pattern));)*
    };
}

macro_rules! child_process {
    () => {
        r#"['"](?:node:)?child_process['"]"#
    };
}

patterns! {
    // `const { exec, execSync: run } = require(…)`, or an import.
    SHELL_NAMES = concat!(
        r"(?:\{([^{}]*)\}\s*=\s*require\s*\(\s*", child_process!(), r"\s*\)",
        r"|\bimport\s+(?:[\w$]+\s*,\s*)?\{([^{}]*)\}\s*from\s*", child_process!(), ")"
    );
    // `const cp = require(…)`, `import * as cp from …`.
    SHELL_MODULE = concat!(
        r"(?:([\w$]+)\s*=\s*require\s*\(\s*", child_process!(), r"\s*\)",
        r"|\bimport\s+(?:\*\s*as\s+)?([\w$]+)\s+from\s*", child_process!(), ")"
    );
    REQUIRED_EXEC = concat!(
        r"require\s*\(\s*", child_process!(), r"\s*\)\s*\.\s*exec(?:Sync)?\s*\("
    );
    CALL = r"(?:([\w$]+)\s*\.\s*)?([\w$]+)\s*\(";
    PYTHON_SHELL = r"(?:\bsubprocess\.(?:run|call)|\bPopen|\bcheck_call|\bcheck_output)\s*\(";
    SHELL_TRUE = r"\bshell\s*=\s*True\b";
    HASHLIB = r"(?i)hashlib\.(?:md5|sha1)\b";
    OTHER_WEAK = r#"(?i)(\b(?:md5|sha1)\.(?:New|Sum)\b|createHash\s*\(\s*['"](?:md5|sha1)['"])"#;
    NOT_FOR_SECURITY = r"\busedforsecurity\s*=\s*False\b";
    // Copies with no bound; `.gets` and `->strcpy` are something else.
    COPY = r"(?:^|std::|[^\w.>:])(gets|strcpy|strcat)\s*\(([^;]*)";
    DECLARATION = r"^(?:extern\s+)?(?:char|int|void)\b[\s*]*(?:gets|strcpy|strcat)\s*\(";
    FORMAT = concat!(
        r"(?:^|std::|[^\w.>:])(?:printf\s*\(|fprintf\s*\(\s*[\w.>\[\]-]+\s*,|syslog\s*\(\s*\w+\s*,)",
        r"\s*([A-Za-z_]\w*(?:(?:\.|->)\w+|\[[^\]]*\])*)\s*\)"
    );
    CATCH_BRACE = r"(?:^|[}\s])catch\b[^{};]*\{$";
    CATCH_HEADER = r"^(?:\}\s*)?catch\b[^{};]*$";
}

/// Whether the C rules apply: by extension, or for text of no known file, by
/// an `#include`.
pub(super) fn is_c_source(path: &str, lines: &[&str]) -> bool {
    let extension = crate::util::ext(path).to_lowercase();
    match extension.as_str() {
        "" => lines.iter().any(|line| line.starts_with("#include")),
        ".c" | ".h" | ".cc" | ".cpp" | ".cxx" | ".hpp" | ".hh" => true,
        _ => false,
    }
}

/// `gets`, or `strcpy` and `strcat` from something other than a literal. The
/// line is without its string literals and comments.
pub(super) fn is_unbounded_copy(code: &str) -> bool {
    !DECLARATION.is_match(code.trim())
        && COPY.captures_iter(code).any(|found| {
            // A prototype, as headers declare these functions.
            let arguments = found[2].trim_start();
            if arguments.starts_with("char ") || arguments.starts_with("const ") {
                return false;
            }
            let source = found[2].split_once(',').map_or("", |(_, source)| source);
            // A literal source is gone, leaving nothing before the bracket.
            &found[1] == "gets" || !source.trim_start().starts_with(')')
        })
}

/// `printf(message)`, where the variable is read as a format. The line is
/// without its string literals and comments.
pub(super) fn is_variable_format(code: &str) -> bool {
    FORMAT.captures_iter(code).any(|found| {
        // An upper-case name is a macro, most likely for a literal.
        found[1].chars().any(|c| c.is_ascii_lowercase())
    })
}

/// Whether a `catch` block opened on this line holds nothing at all. A comment
/// in it says the error is ignored on purpose.
pub(super) fn opens_empty_catch(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim();
    if !line.contains("catch") {
        return false;
    }
    let mut following = lines[index + 1..]
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty());
    let opened =
        CATCH_BRACE.is_match(line) || CATCH_HEADER.is_match(line) && following.next() == Some("{");
    opened && following.next().is_some_and(|line| line.starts_with('}'))
}

/// Whether every weak hash on the line is declared not to be for security.
pub(super) fn not_for_security(lines: &[&str], index: usize) -> bool {
    let line = lines[index];
    let mut hashes = HASHLIB.find_iter(line).peekable();
    hashes.peek().is_some()
        && !OTHER_WEAK.is_match(line)
        && hashes.all(|hash| {
            arguments(lines, index, hash.end()).is_some_and(|text| NOT_FOR_SECURITY.is_match(&text))
        })
}

/// The names a JavaScript file gives `child_process` and its `exec`.
#[derive(Default)]
pub(super) struct ShellCalls {
    functions: HashSet<String>,
    modules: HashSet<String>,
}

impl ShellCalls {
    pub(super) fn read(content: &str) -> Self {
        let mut calls = ShellCalls::default();
        if !content.contains("child_process") {
            return calls;
        }
        for found in SHELL_NAMES.captures_iter(content) {
            let list = found.get(1).or(found.get(2)).map_or("", |m| m.as_str());
            for entry in list.split(',') {
                // `exec`, `exec: run`, or `exec as run`.
                let mut words = entry
                    .split(|c: char| c.is_whitespace() || c == ':')
                    .filter(|word| !word.is_empty());
                let Some(imported) = words.next() else {
                    continue;
                };
                if matches!(imported, "exec" | "execSync") {
                    let local = words.next_back().unwrap_or(imported);
                    calls.functions.insert(local.to_string());
                }
            }
        }
        for found in SHELL_MODULE.captures_iter(content) {
            if let Some(name) = found.get(1).or(found.get(2)) {
                calls.modules.insert(name.as_str().to_string());
            }
        }
        calls
    }

    /// Whether the line starts a shell command built from parts.
    pub(super) fn is_injection(&self, lines: &[&str], index: usize) -> bool {
        let line = lines[index];
        let shell_true = line.contains('(')
            && PYTHON_SHELL.find_iter(line).any(|call| {
                arguments(lines, index, call.start()).is_some_and(|text| SHELL_TRUE.is_match(&text))
            });
        if shell_true {
            return true;
        }
        let built = |open: usize| {
            arguments(lines, index, open).is_some_and(|text| is_built(first_argument(&text)))
        };
        if line.contains("child_process")
            && REQUIRED_EXEC.find_iter(line).any(|m| built(m.end() - 1))
        {
            return true;
        }
        if self.functions.is_empty() && self.modules.is_empty() {
            return false;
        }
        CALL.captures_iter(line).any(|found| {
            let (Some(all), Some(name)) = (found.get(0), found.get(2)) else {
                return false;
            };
            let shell = match found.get(1) {
                Some(module) => {
                    self.modules.contains(module.as_str())
                        && matches!(name.as_str(), "exec" | "execSync")
                }
                // Not `pattern.exec(text)` or other methods.
                None => {
                    !line[..name.start()].trim_end().ends_with('.')
                        && self.functions.contains(name.as_str())
                }
            };
            shell && built(all.end() - 1)
        })
    }
}

/// The text between the first bracket at or after byte `from` of a line and
/// the one closing it, which may be some lines down.
fn arguments(lines: &[&str], index: usize, from: usize) -> Option<String> {
    let mut text = String::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut start = from;
    for line in lines.iter().skip(index).take(MAX_CALL_LINES) {
        let mut escaped = false;
        let mut previous = ' ';
        for c in line.get(start..).unwrap_or_default().chars() {
            if let Some(open) = quote {
                if !escaped && c == open {
                    quote = None;
                }
                escaped = !escaped && c == '\\';
            } else {
                match c {
                    '"' | '\'' | '`' => quote = Some(c),
                    '#' if previous.is_whitespace() => break,
                    '/' if previous == '/' => {
                        text.pop();
                        break;
                    }
                    '(' => {
                        depth += 1;
                        if depth == 1 {
                            previous = c;
                            continue;
                        }
                    }
                    ')' => {
                        depth = depth.checked_sub(1)?;
                        if depth == 0 {
                            return Some(text);
                        }
                    }
                    _ => {}
                }
            }
            if depth > 0 {
                text.push(c);
                if text.len() > MAX_CALL_BYTES {
                    return None;
                }
            }
            previous = c;
        }
        // Only template literals run over lines.
        quote = quote.filter(|&q| q == '`');
        text.push('\n');
        start = 0;
    }
    None
}

/// The byte positions of `separator` outside brackets and quotes.
fn separators(text: &str, separator: char) -> Vec<usize> {
    let mut found = Vec::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (at, c) in text.char_indices() {
        if let Some(open) = quote {
            if !escaped && c == open {
                quote = None;
            }
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if c == separator && depth == 0 => found.push(at),
            _ => {}
        }
    }
    found
}

fn first_argument(arguments: &str) -> &str {
    let end = separators(arguments, ',').first().copied();
    arguments[..end.unwrap_or(arguments.len())].trim()
}

/// Whether a string is put together from something that is not a literal.
fn is_built(expression: &str) -> bool {
    if expression.starts_with('`') && expression.contains("${") {
        return true;
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for at in separators(expression, '+') {
        parts.push(&expression[start..at]);
        start = at + 1;
    }
    parts.push(&expression[start..]);
    let literal = |part: &str| {
        let part = part.trim();
        part.starts_with(['"', '\'']) || part.starts_with('`') && !part.contains("${")
    };
    parts.len() > 1 && !parts.iter().all(|part| literal(part))
}
