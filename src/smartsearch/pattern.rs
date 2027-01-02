//! Line-based security and quality findings. Every echoed source line goes
//! through [`safe_snippet`], whatever it was reported for.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

use super::lines::{
    brace_delta, classify_comment_line_for, detect_deep_nesting_for, indentation, indented_to,
    is_brace_function, is_python_function, python_body_end, strip_strings_and_comment,
    strip_strings_and_comment_for, uses_hash_comments,
};
use super::{calls, re2, secrets};
use crate::model::FileSnapshot;

macro_rules! patterns {
    ($($name:ident = $pattern:expr;)*) => {
        $(static $name: LazyLock<Regex> = LazyLock::new(|| re2($pattern));)*
    };
}

/// One selected column, possibly a function call or a placeholder.
macro_rules! sql_column {
    () => {
        r#"(\*|\$\{[^}]*\}|\{[^}]*\}|%[sv]|[\w.\[\]"\x60]+(\([^)]*\))?(\s+AS\s+\w+)?)"#
    };
}

/// Credentials recognizable by their own shape, whatever they are called.
macro_rules! token_forms {
    () => {
        concat!(
            r"(?:AKIA|ASIA)[0-9A-Z]{16}",
            r"|\b[sr]k_(?:live|test)_[0-9A-Za-z]{10,}|\bwhsec_[0-9A-Za-z]{20,}",
            r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}",
            r"|\bglpat-[A-Za-z0-9_-]{20,}|\bhf_[A-Za-z0-9]{30,}|\bnpm_[A-Za-z0-9]{36}",
            r"|\bpypi-[A-Za-z0-9_-]{30,}|\bdop_v1_[a-f0-9]{64}|\bdapi[a-f0-9]{32}",
            r"|\bsk-[A-Za-z0-9_-]{20,}|xox[baprs]-[0-9A-Za-z-]{10,}",
            r"|https://hooks\.slack\.com/services/[A-Za-z0-9/]{20,}",
            r"|\bAIza[0-9A-Za-z_-]{30,}|\bSG\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}",
            // A JSON Web Token.
            r"|\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
            r"|-----BEGIN (?:[A-Z]+ )*PRIVATE KEY(?: BLOCK)?-----",
        )
    };
}

patterns! {
    ERROR_ASSIGNMENT = r"(?i)\b((?:err|error)\w*)\s*:?=(?:[^=>]|$)";
    // Go's, spelled as Go spells them: `http.get` is Node's.
    RESOURCE_OPEN = r"\b(os\.(Open|OpenFile|Create)|sql\.Open|net\.Dial|http\.Get)\s*\(";
    // An error that is received from a call, rather than made to be kept.
    ERROR_RECEIVED = r"=\s*[\w.\[\]]+\(";
    ERROR_MADE = r"=\s*(errors\.New|fmt\.Errorf)\(";
    // A number given a name, as in `timeoutMs: 1500` and `limit = 72000`, or
    // given to one in a table, as in `[404]: "NOT_FOUND"`.
    NAMED_NUMBER = r#"([A-Za-z_$][\w$]{2,}['"]?\s*(:=|[:=])\s*-?\d+\s*([,;)}\]]|$)|^\[?-?\d+\]?\s*:\s*['"A-Z])"#;
    ASSIGNMENT_VAR = r"(?i)([a-z_][a-z0-9_]*)\s*,\s*[a-z_][a-z0-9_]*\s*:?=\s*";
    SECRET_PLACEHOLDER = r"(?i)(example|placeholder|changeme|dummy|sample|test[_-]?key|your[_-]|xxxx|0000000|1111111|<[^>]+>|\$\{)";
    MAGIC_NUMBER = r"\b([0-9]{3,}|0x[0-9A-Fa-f]{3,})\b";
    CONST_DECL = r"(?i)^\s*(const|final|static\s+final|readonly|let\s+[A-Z0-9_]+\s*=|[A-Z][A-Z0-9_]{2,}\s*[:=])";
    EXCEPT_HEADER = r"^except\b[^:]*:\s*(#.*)?$";

    // Requires the shape of a statement or condition, so that prose such as
    // "failed to delete user" does not count as SQL.
    SQL_STRUCTURE = concat!(
        "(?i)(",
        r"\bSELECT\s+(DISTINCT\s+)?", sql_column!(), r"(\s*,\s*", sql_column!(), r")*\s+FROM\b",
        r#"|\bSELECT\s*["']\s*\+[^\n]*\bFROM\b"#,
        r#"|\bINSERT\s+(OR\s+\w+\s+|IGNORE\s+)?INTO\s*[\w.\[\]]*\s*(\(|VALUES\b|SELECT\b|["'\x60]\s*\+|\$\{|\{|%[sv])"#,
        r#"|\bUPDATE\b[^\n]{0,80}?\bSET\s+[\w.\[\]"\x60]+\s*="#,
        r#"|\bDELETE\s+FROM\s*([\w.\[\]"\x60]+\s+WHERE\b|["'\x60]\s*\+|\$\{|\{|%[sv])"#,
        r#"|(?-i:\bDELETE\s+FROM)\s+[\w.]+\s*["'\x60]\s*\+"#,
        r#"|\b(WHERE|AND|OR)\s+[\w.\[\]"\x60]+\s*(=|!=|<>|<=|>=|\s+LIKE\s)\s*['?$%{:]"#,
        r#"|\bWHERE\s+[\w.\[\]"\x60]+\s*(=|!=|<>|<=|>=|<|>|\s+LIKE\b|\s+IN\s*\()"#,
        ")"
    );
    // A value spliced into a string.
    SQL_DYNAMIC = concat!(
        "(?i)(",
        r#"["'\x60]\s*\+\s*[A-Za-z_$(]|[\w)\]]\s*\+\s*["'\x60]"#,
        r#"|\$\{|\bf["'][^\n]*\{|Sprintf\s*\([^\n]*%[+#]?[svdqx]|\.format\s*\(|["']\s*%\s*[\w(]|["']\s*\.\s*\$"#,
        ")"
    );

    HARDCODED_NAMED = r#"(?i)(api[_-]?key|secret|password|passwd|token|auth[_-]?token|private[_-]?key)[^\n]{0,30}['"]?\s*[=:]\s*['"]([^'"\s]{16,})['"]"#;
    HARDCODED_SECRET = concat!(
        "((?i)",
        r#"(api[_-]?key|secret|password|passwd|token|auth[_-]?token|private[_-]?key)[^\n]{0,30}['"]?\s*[=:]\s*['"][^'"\s]{16,}['"]"#,
        "|(?-i)",
        token_forms!(),
        ")"
    );
    CREDENTIAL_NAME = r#"(?i)(api[_-]?key|secret|passw(or)?d|token|private[_-]?key)\w*['"]?\s*(:=|=>|[=:])\s*['"]"#;

    SECRET_TOKEN = concat!("(", token_forms!(), ")");
    // The body of a key that spans lines, as in a doc comment.
    KEY_BLOCK = r"-----BEGIN [A-Z ]*PRIVATE KEY(?: BLOCK)?-----\r?\n(?s:.*?)(?:-----END [A-Z ]*PRIVATE KEY(?: BLOCK)?-----|\z)";
    SECRET_QUOTED = r#"([=:]>?\s*)(['"])([^'"\s]{8,})(['"])"#;
    // A value whose closing quote was cut off with the rest of a long line.
    CUT_VALUE = r#"(['"`])[^'"`\s]{6,}$"#;
    SAFE_YAML_LOADER = r"\b(?:SafeLoader|CSafeLoader|BaseLoader|CBaseLoader)\b";
}

/// Checks whether `target` holds a non-placeholder hardcoded token or named
/// long secret, evaluating `SECRET_PLACEHOLDER` strictly on the captured secret
/// value rather than the whole line (so generics like `Map<string, string>` or
/// comments containing "example" cannot suppress real secrets).
fn has_hardcoded_secret_value(target: &str) -> bool {
    if SECRET_TOKEN
        .find_iter(target)
        .any(|m| !SECRET_PLACEHOLDER.is_match(m.as_str()))
    {
        return true;
    }
    HARDCODED_NAMED.captures_iter(target).any(|cap| {
        let (Some(name), Some(val)) = (cap.get(1), cap.get(2)) else {
            return false;
        };
        let value = val.as_str();
        !SECRET_PLACEHOLDER.is_match(value) && secrets::is_secret_value(name.as_str(), value)
    })
}

/// A pattern matched against single lines.
struct Rule {
    name: &'static str,
    regex: Regex,
    severity: &'static str,
    category: &'static str,
    /// Also fires on comments, and then only on comments.
    match_comments: bool,
    /// Sees the line without comments and string literals.
    match_stripped: bool,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |name, pattern, severity, category| Rule {
        name,
        regex: re2(pattern),
        severity,
        category,
        match_comments: false,
        match_stripped: false,
    };
    vec![
        Rule {
            regex: HARDCODED_SECRET.clone(),
            ..rule("HardcodedSecret", "", "warning", "security")
        },
        Rule {
            match_comments: true,
            ..rule("TODO", r"(?i)\b(todo|fixme|hack|xxx)\b", "info", "quality")
        },
        Rule {
            match_stripped: true,
            ..rule(
                "ConsoleLog",
                r"(?i)\b(console\.(log|debug|info|warn|error)|println|fmt\.Print[a-z]*)\b",
                "suggestion",
                "quality",
            )
        },
        rule(
            "EmptyCatch",
            r"(?i)(catch\s*\([^)]*\)\s*\{\s*\}|\bcatch\s*\{\s*\}|except(\s+[A-Za-z0-9_.,\s]+)?\s*:\s*pass\b)",
            "warning",
            "quality",
        ),
        // Also needs SQL_DYNAMIC.
        Rule {
            regex: SQL_STRUCTURE.clone(),
            ..rule("SQLInjection", "", "warning", "security")
        },
        // Calls that need more than one line's text are in `calls`.
        rule(
            "CommandInjection",
            concat!(
                "(?i)(",
                r#"exec\.Command\s*\(\s*"(?:sh|bash|cmd)"\s*,\s*"(?:-c|/c)""#,
                r"|os\.system\s*\([^)]*(\+|\{|%)",
                r"|subprocess\.get(?:status)?output\s*\([^)]*(\+|\{|%)",
                r"|child_process\.exec(?:Sync)?\s*\([^)]*(\+|\$\{)",
                ")"
            ),
            "warning",
            "security",
        ),
        rule(
            "InsecureTLS",
            r"(?i)(InsecureSkipVerify\s*:\s*true|rejectUnauthorized\s*:\s*false|verify\s*=\s*False)",
            "warning",
            "security",
        ),
        rule(
            "WeakCrypto",
            concat!(
                r#"(?i)(\b(?:md5|sha1)\.(?:New|Sum)\b"#,
                r#"|\b(?:des|rc4)\.NewCipher\b"#,
                r#"|hashlib\.(?:md5|sha1)\b"#,
                r#"|createHash\s*\(\s*['"](?:md5|sha1)['"]\s*\)"#,
                r#"|MessageDigest\.getInstance\s*\(\s*['"](?:MD5|SHA-?1)['"]\s*\)"#,
                r#"|\b(?:MD5|SHA1)\.Create\s*\(\s*\)"#,
                r#"|['"]AES/ECB/|MODE_ECB\b)"#,
            ),
            "warning",
            "security",
        ),
        rule(
            "XSS",
            concat!(
                r#"(\bdangerouslySetInnerHTML\b"#,
                r#"|\.(?:innerHTML|outerHTML)\s*\+?=\s*[^'"`\s;]"#,
                r#"|\bdocument\.write(?:ln)?\s*\("#,
                r#"|\bv-html\s*=)"#,
            ),
            "warning",
            "security",
        ),
        rule(
            "UnsafeDeserialization",
            r"\b(?:pickle|cPickle|marshal)\.loads?\s*\(|\byaml\.load\s*\(|\bshelve\.open\s*\(",
            "warning",
            "security",
        ),
        Rule {
            match_stripped: true,
            ..rule(
                "CodeInjection",
                r"(?:^|[^\w.])(?:eval\s*\(\s*[^)\s]|new\s+Function\s*\()",
                "warning",
                "security",
            )
        },
    ]
});

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatternMatch {
    pub pattern: &'static str,
    pub line: usize,
    /// The redacted source line, or a description for whole-block findings.
    pub content: String,
    /// "info", "suggestion", or "warning".
    pub severity: &'static str,
    pub category: &'static str,
}

/// Finds security, quality, style, and maintainability problems in a file.
#[derive(Clone, Copy, Debug, Default)]
pub struct PatternDetector;

impl PatternDetector {
    pub fn new() -> Self {
        Self
    }

    /// Findings ordered by line, then pattern name.
    pub fn analyze_file(&self, content: &str) -> Vec<PatternMatch> {
        self.analyze_source("", content)
    }

    /// [`PatternDetector::analyze_file`] for a file of known path, whose
    /// extension says which language's rules apply.
    pub fn analyze_source(&self, path: &str, content: &str) -> Vec<PatternMatch> {
        self.analyze(path, content, None, true, None)
    }

    /// [`PatternDetector::analyze_source`] backed by an already-parsed
    /// [`FileSnapshot`], using its exact symbol spans for `LongFunction` and
    /// optionally reusing precomputed deep-nesting locations.
    pub fn analyze_snapshot(
        &self,
        file: &FileSnapshot,
        precomputed_nesting: Option<&[(usize, usize)]>,
    ) -> Vec<PatternMatch> {
        self.analyze(
            &file.path,
            &file.content,
            Some(file),
            true,
            precomputed_nesting,
        )
    }

    /// Those of [`PatternDetector::analyze_source`] that concern security or
    /// are warnings: what a change is checked for, without the work of finding
    /// the rest.
    pub fn analyze_problems(&self, path: &str, content: &str) -> Vec<PatternMatch> {
        let mut found = self.analyze(path, content, None, false, None);
        found.retain(|m| m.category == "security" || m.severity == "warning");
        found
    }

    fn analyze(
        &self,
        path: &str,
        content: &str,
        snapshot: Option<&FileSnapshot>,
        suggestions: bool,
        precomputed_nesting: Option<&[(usize, usize)]>,
    ) -> Vec<PatternMatch> {
        let normalized = content.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut matches = Vec::new();
        let mut in_block_comment = false;
        let hash_comments = uses_hash_comments(path);
        let c_source = calls::is_c_source(path, &lines);
        // Text of no known path is checked for everything.
        let go = path.is_empty() || path.ends_with(".go");
        // Tests print and spell out their values as a matter of course.
        let test = crate::parser::is_test_path(path);
        let shell = calls::ShellCalls::read(&normalized);

        for (index, &line) in lines.iter().enumerate() {
            let number = index + 1;
            let trimmed = line.trim();
            let (comment_only, next_block) =
                classify_comment_line_for(trimmed, in_block_comment, hash_comments);
            in_block_comment = next_block;
            let stripped = strip_strings_and_comment_for(line, hash_comments);
            let comment_tail = if comment_only {
                ""
            } else {
                trailing_comment(line)
            };
            let no_comment = &line[..line.len().saturating_sub(comment_tail.len())];
            let secrets = if comment_only {
                Vec::new()
            } else {
                secrets::named_secrets(no_comment)
            };
            let mut command_injection = false;
            let mut report = |pattern, severity, category, content| {
                matches.push(PatternMatch {
                    pattern,
                    line: number,
                    content,
                    severity,
                    category,
                });
            };

            for rule in RULES.iter() {
                if comment_only && !rule.match_comments {
                    continue;
                }
                let target = if rule.match_comments && !comment_only {
                    comment_tail
                } else if rule.match_stripped {
                    &stripped
                } else if matches!(
                    rule.name,
                    "SQLInjection" | "XSS" | "UnsafeDeserialization" | "HardcodedSecret"
                ) {
                    no_comment
                } else {
                    line
                };
                let found = if rule.name == "HardcodedSecret" {
                    !secrets.is_empty() || has_hardcoded_secret_value(target)
                } else {
                    rule.regex.is_match(target)
                };
                if !found
                    || rule.name == "ConsoleLog" && test
                    || rule.name == "SQLInjection" && !SQL_DYNAMIC.is_match(no_comment)
                    || rule.name == "WeakCrypto" && calls::not_for_security(&lines, index)
                    || rule.name == "UnsafeDeserialization"
                        && no_comment.contains("yaml.load")
                        && SAFE_YAML_LOADER.is_match(no_comment)
                {
                    continue;
                }
                command_injection |= rule.name == "CommandInjection";
                report(
                    rule.name,
                    rule.severity,
                    rule.category,
                    safe_snippet(trimmed),
                );
            }

            if comment_only {
                continue;
            }
            if !command_injection && shell.is_injection(&lines, index) {
                report(
                    "CommandInjection",
                    "warning",
                    "security",
                    safe_snippet(trimmed),
                );
            }
            if c_source {
                if calls::is_unbounded_copy(&stripped) {
                    report(
                        "BufferOverflow",
                        "warning",
                        "security",
                        safe_snippet(trimmed),
                    );
                }
                if calls::is_variable_format(&stripped) {
                    report("FormatString", "warning", "security", safe_snippet(trimmed));
                }
            }
            if calls::opens_empty_catch(&lines, index) {
                report("EmptyCatch", "warning", "quality", safe_snippet(trimmed));
            }
            if EXCEPT_HEADER.is_match(trimmed) && only_pass_body(&lines, index) {
                report("EmptyCatch", "warning", "quality", safe_snippet(trimmed));
            }
            // What is declared outside functions has nowhere to be returned.
            let received = || {
                path.is_empty() || ERROR_RECEIVED.is_match(trimmed) && !ERROR_MADE.is_match(trimmed)
            };
            if go
                && !line.starts_with("var ")
                && is_error_not_handled_nearby(&lines, index)
                && received()
            {
                report(
                    "ErrorNotReturned",
                    "warning",
                    "quality",
                    safe_snippet(trimmed),
                );
            }
            if go && is_unclosed_resource(&lines, index) {
                report(
                    "UnclosedResource",
                    "suggestion",
                    "quality",
                    safe_snippet(trimmed),
                );
            }
            if !test
                && has_suspicious_magic_number(trimmed, &stripped)
                && !NAMED_NUMBER.is_match(trimmed)
            {
                report("MagicNumber", "suggestion", "style", safe_snippet(trimmed));
            }
            if line.len() > 200 {
                let content = "Line exceeds 200 characters".to_string();
                report("LongLine", "suggestion", "style", content);
            }
        }

        if !suggestions {
            matches.sort_by_key(|m| (m.line, m.pattern));
            return matches;
        }
        let lengths = snapshot
            .filter(|f| !f.symbols.is_empty())
            .map(snapshot_function_lengths)
            .unwrap_or_else(|| function_lengths(&lines));
        for (line, length) in lengths {
            if length > 100 {
                matches.push(PatternMatch {
                    pattern: "LongFunction",
                    line,
                    content: format!("Function has {length} lines (>100), consider splitting"),
                    severity: "suggestion",
                    category: "maintainability",
                });
            }
        }
        let owned_nested;
        let nested: &[(usize, usize)] = if let Some(pre) = precomputed_nesting {
            pre
        } else {
            owned_nested = if indented_to(&lines, 5) {
                crate::parser::deep_nesting(path, &normalized, 5)
                    .unwrap_or_else(|| detect_deep_nesting_for(&lines, 5, hash_comments))
            } else {
                Vec::new()
            };
            &owned_nested
        };
        for &(line, depth) in nested {
            matches.push(PatternMatch {
                pattern: "NestedCallbacks",
                line,
                content: format!(
                    "Nesting depth reaches {depth} levels; consider extracting helper functions"
                ),
                severity: "suggestion",
                category: "maintainability",
            });
        }

        matches.sort_by_key(|m| (m.line, m.pattern));
        matches
    }

    pub fn get_security_issues(&self, matches: &[PatternMatch]) -> Vec<PatternMatch> {
        in_category(matches, "security")
    }

    pub fn get_quality_issues(&self, matches: &[PatternMatch]) -> Vec<PatternMatch> {
        in_category(matches, "quality")
    }
}

fn snapshot_function_lengths(file: &FileSnapshot) -> Vec<(usize, usize)> {
    let mut lengths: Vec<(usize, usize)> = file
        .symbols
        .iter()
        .filter(|s| {
            matches!(
                s.kind.as_str(),
                "function" | "method" | "async_function" | "async_method"
            )
        })
        .map(|s| {
            let start = s.location.line;
            let end = s.location.end_line.max(start);
            (start, end - start + 1)
        })
        .collect();
    lengths.sort_unstable();
    lengths.dedup();
    lengths
}

fn in_category(matches: &[PatternMatch], category: &str) -> Vec<PatternMatch> {
    matches
        .iter()
        .filter(|m| m.category == category)
        .cloned()
        .collect()
}

fn has_suspicious_magic_number(trimmed: &str, stripped: &str) -> bool {
    if CONST_DECL.is_match(trimmed)
        || trimmed.starts_with("import ")
        || trimmed.starts_with("case ")
    {
        return false;
    }
    // Hexadecimal constants do not parse and are skipped.
    MAGIC_NUMBER.find_iter(stripped).any(|token| {
        token
            .as_str()
            .parse::<i64>()
            .is_ok_and(|value| !is_benign_number(value))
    })
}

fn is_benign_number(value: i64) -> bool {
    // HTTP status codes, calendar years, and well-known sizes and ports. The
    // ranges also cover 256, 512, and 2048.
    matches!(
        value,
        200..=599
            | 1990..=2099
            | 100
            | 128
            | 1000
            | 1024
            | 3000
            | 3600
            | 4096
            | 5432
            | 6379
            | 8000
            | 8080
            | 8192
            | 8443
            | 9000
            | 16384
            | 32768
            | 65535
            | 65536
            | 86400
    )
}

/// The first line and length of every function body.
fn function_lengths(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut lengths = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let trimmed = lines[index].trim();
        if is_python_function(trimmed) {
            let end = python_body_end(lines, index);
            lengths.push((index + 1, end - index));
            index = end;
            continue;
        }
        if !is_brace_function(trimmed) {
            index += 1;
            continue;
        }

        let mut depth = 0i64;
        let mut seen_brace = false;
        let mut end = index;
        while end < lines.len() {
            let (open, close) = brace_delta(lines[end]);
            seen_brace |= open > 0;
            depth += open as i64 - close as i64;
            if seen_brace && depth <= 0 {
                break;
            }
            // A declaration ending before any brace has no body to measure.
            if !seen_brace && strip_strings_and_comment(lines[end]).trim().ends_with(';') {
                break;
            }
            end += 1;
        }
        if !seen_brace {
            index += 1;
            continue;
        }
        let end = end.min(lines.len() - 1);
        lengths.push((index + 1, end - index + 1));
        index = end + 1;
    }
    lengths
}

fn is_error_not_handled_nearby(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim();
    let code = strip_strings_and_comment(line);
    let Some(captures) = ERROR_ASSIGNMENT.captures(&code) else {
        return false;
    };
    if line.starts_with("//")
        || line.starts_with('#')
        || line.starts_with("if ")
        || line.starts_with("return ")
        || line.contains("; err != nil")
        || line.contains("; err == nil")
    {
        return false;
    }
    let name = &captures[1];
    // The value may span lines (a closure, or a call taking one), so look for
    // the handling after the whole statement.
    let last = statement_end(lines, index);
    if last > index && uses_name(lines[last], name) {
        return false;
    }
    let end = (last + 6).min(lines.len());
    !lines[last + 1..end]
        .iter()
        .any(|following| following.trim() == "return" || uses_name(following, name))
}

/// The line on which the brackets opened at `index` close.
fn statement_end(lines: &[&str], index: usize) -> usize {
    let mut depth = 0i64;
    for (at, line) in lines.iter().enumerate().skip(index).take(200) {
        for c in strip_strings_and_comment(line).chars() {
            match c {
                '(' | '{' | '[' => depth += 1,
                ')' | '}' | ']' => depth -= 1,
                _ => {}
            }
        }
        if depth <= 0 {
            return at;
        }
    }
    index
}

/// Whether `line` reads the variable `name`, as opposed to only assigning it.
fn uses_name(line: &str, name: &str) -> bool {
    // f-string or template interpolation: {err}, ${err.message}, {err!r}.
    if line
        .split_once(&format!("{{{name}"))
        .is_some_and(|(_, after)| after.starts_with(['}', '.', '!', ':']))
    {
        return true;
    }
    let code = strip_strings_and_comment(line);
    let bytes = code.as_bytes();
    let is_word = |byte: &u8| *byte == b'_' || byte.is_ascii_alphanumeric();
    code.match_indices(name).any(|(start, _)| {
        let end = start + name.len();
        if start > 0 && is_word(&bytes[start - 1]) || bytes.get(end).is_some_and(is_word) {
            return false;
        }
        let after = code[end..].trim();
        !(after.starts_with(":=") || after.starts_with('=') && !after.starts_with("=="))
    })
}

/// Whether the block opened at `index` holds just "pass".
fn only_pass_body(lines: &[&str], index: usize) -> bool {
    let next_code = |from: usize| {
        (from..lines.len()).find(|&at| {
            let trimmed = lines[at].trim();
            !trimmed.is_empty() && !trimmed.starts_with('#')
        })
    };
    let Some(body) = next_code(index + 1) else {
        return false;
    };
    let statement = lines[body].split('#').next().unwrap_or_default().trim();
    (statement == "pass" || statement == "...")
        && next_code(body + 1)
            .is_none_or(|after| indentation(lines[after]) <= indentation(lines[index]))
}

/// The comment at the end of a line of code, or "".
fn trailing_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote = None;
    let mut index = 0;
    while index < bytes.len() {
        let c = bytes[index];
        if let Some(open) = quote {
            if c == b'\\' {
                index += 1;
            } else if c == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        let previous = index.checked_sub(1).map(|at| bytes[at]);
        match c {
            // A Rust lifetime, not a string.
            b'\'' if matches!(previous, Some(b'<' | b'&')) => {}
            b'"' | b'\'' | b'`' => quote = Some(c),
            _ => {
                let rest = &bytes[index..];
                let spaced = matches!(previous, None | Some(b' ' | b'\t'));
                if rest.starts_with(b"//")
                    || rest.starts_with(b"/*")
                    || spaced && (c == b'#' || rest.starts_with(b"-- "))
                {
                    // `index` is at an ASCII byte, so it is a boundary.
                    return &line[index..];
                }
            }
        }
        index += 1;
    }
    ""
}

fn is_unclosed_resource(lines: &[&str], index: usize) -> bool {
    let line = lines[index].trim();
    // What is returned is the caller's to close.
    if !RESOURCE_OPEN.is_match(line) || line.contains("defer ") || line.starts_with("return ") {
        return false;
    }
    let captures = ASSIGNMENT_VAR.captures(line);
    let name = captures.as_ref().map(|captures| &captures[1]);
    let close = name.map(|name| format!("{name}.Close("));
    let end = (index + 12).min(lines.len());
    !lines[index + 1..end].iter().any(|following| {
        // Trimmed, so a line ending in "defer" does not count.
        let following = following.trim();
        close
            .as_ref()
            .is_some_and(|close| following.contains(close))
            || following.contains("defer ") && following.contains(".Close(")
            || name.is_some_and(|name| hands_over(following, name))
    })
}

/// Whether a line returns the variable itself, alone or in a struct.
fn hands_over(line: &str, name: &str) -> bool {
    line.strip_prefix("return ").is_some_and(|values| {
        values
            .split([',', '{', '}'])
            .map(|value| value.rsplit(':').next().unwrap_or(value))
            .any(|value| value.trim().trim_start_matches('&') == name)
    })
}

/// Fast ASCII prefilter returning true only when `text` contains at least one
/// keyword or token prefix required by `KEY_BLOCK`, `secrets::maskable`,
/// `HARDCODED_SECRET`, `SECRET_TOKEN`, or `CREDENTIAL_NAME`.
fn may_hold_secret(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 3 {
        return false;
    }
    let contains_ci = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
    };
    const KEYWORDS_CI: [&[u8]; 7] = [
        b"pass", b"pwd", b"secret", b"token", b"key", b"://", b"bearer",
    ];
    if KEYWORDS_CI.into_iter().any(contains_ci) {
        return true;
    }
    const PREFIXES: [&str; 22] = [
        "AKIA",
        "ASIA",
        "sk_",
        "rk_",
        "whsec_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "hf_",
        "npm_",
        "pypi-",
        "dop_v1_",
        "dapi",
        "sk-",
        "xox",
        "AIza",
        "SG.",
        "eyJ",
    ];
    PREFIXES.iter().any(|prefix| text.contains(prefix))
}

/// A declaration or comment with secrets masked, or `None` when none is seen.
/// Used on what is shown without the rest of a file.
pub(crate) fn redact_secrets(text: &str) -> Option<String> {
    // Asked of every symbol and doc comment during indexing: skip regex DFAs
    // completely when none of the required credential keywords or token
    // prefixes appear.
    if !may_hold_secret(text) {
        return None;
    }
    let whole = KEY_BLOCK.replace_all(text, "[REDACTED]");
    let named = secrets::mask(&whole, &secrets::maskable(&whole));
    let mut redacted: Cow<str> = if has_hardcoded_secret_value(&named) {
        redact_secret_line(&named).into()
    } else {
        SECRET_TOKEN.replace_all(&named, "[REDACTED]")
    };
    if CREDENTIAL_NAME.is_match(&redacted) {
        redacted = CUT_VALUE
            .replace_all(&redacted, "${1}[REDACTED]")
            .into_owned()
            .into();
    }
    (redacted != text).then(|| redacted.into_owned())
}

/// A source line as it may be echoed in a result.
fn safe_snippet(line: &str) -> String {
    let named = secrets::maskable(line);
    if !named.is_empty() {
        let masked = secrets::mask(line, &named);
        return redact_quoted(&SECRET_TOKEN.replace_all(&masked, "[REDACTED]"));
    }
    if HARDCODED_SECRET.is_match(line) {
        return redact_secret_line(line);
    }
    let redacted = SECRET_TOKEN.replace_all(line, "[REDACTED]");
    if CREDENTIAL_NAME.is_match(line) {
        return redact_quoted(&redacted);
    }
    redacted.into_owned()
}

/// Masks literal credential values; when none can be isolated, the whole line.
fn redact_secret_line(line: &str) -> String {
    let redacted = redact_quoted(&SECRET_TOKEN.replace_all(line, "[REDACTED]"));
    if redacted == line {
        return "[REDACTED secret value]".to_string();
    }
    redacted
}

fn redact_quoted(line: &str) -> String {
    SECRET_QUOTED
        .replace_all(line, "${1}${2}[REDACTED]${4}")
        .into_owned()
}
