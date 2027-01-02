//! Refactoring hints and complexity estimates for one file.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::lines::{
    brace_delta, classify_comment_line_for, detect_deep_nesting, indentation, indented_to,
    is_brace_function, is_python_function, python_body_end, strip_strings_and_comment_for,
    uses_hash_comments,
};
use super::re2;
use crate::indexer::code_only;
use crate::model::{FileSnapshot, Symbol};

static LONG_PARAMETER_LIST: LazyLock<Regex> =
    LazyLock::new(|| re2(r"(?:func|function|def|fn)\s+(?:\([^)]*\)\s*)?\w+\s*\(([^)]{70,})\)"));
/// A check that a value is there before reading from it, which `?.` says in
/// one go: the value checked, and the one read.
static GUARDED_ACCESS: LazyLock<Regex> = LazyLock::new(|| {
    re2(r"([A-Za-z_$][\w$.]*)\s*!==?\s*(?:null|undefined)\s*&&\s*([A-Za-z_$][\w$.]*)")
});
static TYPE_BLOCK_START: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"^\s*(?:export\s+)?(?:public\s+|private\s+|protected\s+)?",
        r"(?:abstract\s+|final\s+|sealed\s+|pub(?:\([^)]*\))?\s+)?",
        r"(?:class|struct|interface|type\s+\w+\s+struct)\b"
    ))
});
static DECISION: LazyLock<Regex> =
    LazyLock::new(|| re2(r"\b(if|else\s+if|elif|for|while|case|catch|except)\b|&&|\|\|"));

/// Decisions that only some languages spell this way.
static PYTHON_DECISION: LazyLock<Regex> = LazyLock::new(|| re2(r"\b(and|or)\b"));
static RUBY_DECISION: LazyLock<Regex> =
    LazyLock::new(|| re2(r"\b(elsif|unless|until|when|rescue|and|or)\b"));
static PHP_DECISION: LazyLock<Regex> = LazyLock::new(|| re2(r"\b(elseif|foreach|and|or)\b"));
static CSHARP_DECISION: LazyLock<Regex> = LazyLock::new(|| re2(r"\bforeach\b"));
static SWIFT_DECISION: LazyLock<Regex> = LazyLock::new(|| re2(r"\bguard\b"));
/// A Rust match arm, and the catch-all one, which decides nothing.
static RUST_ARM: LazyLock<Regex> = LazyLock::new(|| re2(r"=>"));
static RUST_CATCH_ALL: LazyLock<Regex> = LazyLock::new(|| re2(r"(^|[\s|,{(])_\s*=>"));

/// One hint.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Refactoring {
    /// "complexity", "dead code", "duplication", "maintainability", or
    /// "null safety".
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// "warning" or "suggestion".
    pub severity: &'static str,
    pub title: &'static str,
    pub description: String,
    pub line: usize,
}

/// The estimated cyclomatic complexity of one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionComplexity {
    pub start_line: usize,
    pub end_line: usize,
    pub complexity: usize,
}

/// The estimated cyclomatic complexity of each function and method the parser
/// found, in line order: one, plus its branch keywords, `&&`, `||` and their
/// equivalents in other languages, ternaries, and the branches of Rust `match`
/// and Kotlin `when` other than the catch-all. A nested function is counted by
/// itself, not with the one around it.
pub fn function_complexity(file: &FileSnapshot) -> Vec<FunctionComplexity> {
    let mut functions: Vec<(usize, usize)> = functions_of(file)
        .map(|s| (s.location.line, s.location.end_line.max(s.location.line)))
        .collect();
    // Outer before inner, and one entry for two names of the same function.
    functions.sort_unstable_by_key(|&(start, end)| (start, std::cmp::Reverse(end)));
    functions.dedup();

    let code = code_only(file);
    let branches = match file.language.as_str() {
        "kt" => when_branches(&code),
        _ => Vec::new(),
    };
    let mut results: Vec<FunctionComplexity> = functions
        .iter()
        .map(|&(start_line, end_line)| FunctionComplexity {
            start_line,
            end_line,
            complexity: 1,
        })
        .collect();
    // The functions around the current line, innermost last.
    let mut open: Vec<usize> = Vec::new();
    let mut next = 0;
    for (number, line) in (1..).zip(code.split('\n')) {
        while next < functions.len() && functions[next].0 <= number {
            open.push(next);
            next += 1;
        }
        while open.last().is_some_and(|&at| functions[at].1 < number) {
            open.pop();
        }
        if let Some(&at) = open.last() {
            results[at].complexity += decisions(&file.language, line)
                + branches.get(number - 1).copied().unwrap_or_default();
        }
    }
    results
}

/// The symbols of a file that have a body of statements.
fn functions_of(file: &FileSnapshot) -> impl Iterator<Item = &Symbol> {
    let code = !matches!(file.language.as_str(), "sql" | "proto" | "graphql");
    file.symbols.iter().filter(move |s| {
        code && matches!(
            s.kind.as_str(),
            "function" | "method" | "async_function" | "async_method"
        )
    })
}

/// The decision points on one line of code.
fn decisions(language: &str, line: &str) -> usize {
    let count = |pattern: &Regex| pattern.find_iter(line).count();
    count(&DECISION)
        + ternaries(language, line)
        + match language {
            "py" => count(&PYTHON_DECISION),
            "rb" => count(&RUBY_DECISION),
            "php" => count(&PHP_DECISION),
            "cs" => count(&CSHARP_DECISION),
            "swift" => count(&SWIFT_DECISION),
            "rs" => count(&RUST_ARM).saturating_sub(count(&RUST_CATCH_ALL)),
            _ => 0,
        }
}

/// The ternaries on one line of code. A `?` also marks optional chaining,
/// nullable and optional types, wildcards, `??` and, in Ruby, method names;
/// those are left out by what is around it.
fn ternaries(language: &str, line: &str) -> usize {
    // Whether `cond?a:b` can only be a ternary.
    let unspaced = matches!(language, "c" | "cpp" | "java" | "js");
    if !unspaced && !matches!(language, "ts" | "cs" | "php" | "rb" | "swift") {
        return 0;
    }
    let bytes = line.as_bytes();
    line.match_indices('?')
        .filter(|&(at, _)| {
            let previous = at.checked_sub(1).map(|at| bytes[at]);
            let next = bytes.get(at + 1).copied();
            if previous == Some(b'?') || next == Some(b'?') {
                return false;
            }
            match next {
                // `?.`, but not the `.5` of `a ?.5 : 1`.
                Some(b'.') if !bytes.get(at + 2).is_some_and(u8::is_ascii_digit) => return false,
                // The short ternary of PHP; elsewhere an optional member.
                Some(b':') => return language == "php",
                _ => {}
            }
            let rest = line[at + 1..].trim_start();
            // A wildcard or a type with nothing after it.
            if rest.starts_with([')', ',', '>', ';', ']'])
                || rest.starts_with("extends ")
                || rest.starts_with("super ")
            {
                return false;
            }
            let spaced = previous.is_none_or(|b| b.is_ascii_whitespace())
                && next.is_none_or(|b| b.is_ascii_whitespace());
            spaced || (unspaced && rest.contains(':'))
        })
        .count()
}

/// For each line of Kotlin code, the branches of `when` blocks on it, other
/// than `else`. The arrows of lambdas are inside braces of their own.
fn when_branches(code: &str) -> Vec<usize> {
    let bytes = code.as_bytes();
    let in_word = |at: usize| {
        bytes
            .get(at)
            .is_some_and(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'`')
    };
    let mut lines = vec![0];
    // For each open brace, whether it is the body of a `when` and how deep in
    // parentheses the code around it was.
    let mut blocks: Vec<(bool, usize)> = Vec::new();
    let mut parentheses = 0usize;
    // The depth in parentheses of a `when` whose body has not opened yet.
    let mut when = None;
    for (at, &byte) in bytes.iter().enumerate() {
        match byte {
            b'\n' => lines.push(0),
            b'(' => parentheses += 1,
            b')' => parentheses = parentheses.saturating_sub(1),
            b'{' => {
                let body = when == Some(parentheses);
                if body {
                    when = None;
                }
                blocks.push((body, parentheses));
                parentheses = 0;
            }
            b'}' => parentheses = blocks.pop().map_or(0, |(_, around)| around),
            b'w' if bytes[at..].starts_with(b"when")
                && !(at > 0 && in_word(at - 1))
                && !in_word(at + 4) =>
            {
                let next = code[at + 4..].trim_start();
                if next.starts_with(['(', '{']) {
                    when = Some(parentheses);
                }
            }
            b'-' if bytes.get(at + 1) == Some(&b'>') => {
                let branch = parentheses == 0 && blocks.last().is_some_and(|&(body, _)| body);
                if branch && !code[..at].trim_end().ends_with("else") {
                    if let Some(line) = lines.last_mut() {
                        *line += 1;
                    }
                }
            }
            _ => {}
        }
    }
    lines
}

/// [`function_complexity`] for text with no parsed symbols, which finds only
/// functions that begin with a keyword such as `func`, `def` or `fn`.
pub fn compute_cyclomatic_complexity(content: &str) -> Vec<FunctionComplexity> {
    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    complexity_of(&lines, true)
}

/// Finds refactoring opportunities.
#[derive(Clone, Copy, Debug, Default)]
pub struct RefactoringDetector;

impl RefactoringDetector {
    pub fn new() -> Self {
        Self
    }

    /// [`RefactoringDetector::analyze_file`] for a parsed file, whose symbols
    /// say where its functions and types are.
    pub fn analyze_snapshot(&self, file: &FileSnapshot) -> Vec<Refactoring> {
        self.analyze_snapshot_inner(file, true)
    }

    /// [`RefactoringDetector::analyze_snapshot`] without deep-nesting findings,
    /// for callers that already ran `PatternDetector::analyze_snapshot`.
    pub fn analyze_snapshot_without_nesting(&self, file: &FileSnapshot) -> Vec<Refactoring> {
        self.analyze_snapshot_inner(file, false)
    }

    fn analyze_snapshot_inner(
        &self,
        file: &FileSnapshot,
        include_nesting: bool,
    ) -> Vec<Refactoring> {
        let mut results = self.analyze_parsed(file, include_nesting);
        if include_nesting {
            let normalized = file.content.replace("\r\n", "\n");
            let lines: Vec<&str> = normalized.split('\n').collect();
            if !indented_to(&lines, 5) {
                results.retain(|r| r.title != DEEPLY_NESTED);
            } else if let Some(nested) = crate::parser::deep_nesting(&file.path, &normalized, 5) {
                results.retain(|r| r.title != DEEPLY_NESTED);
                results.extend(nested.into_iter().map(deeply_nested));
                results.sort_by_key(|r| (r.line, r.title));
            }
        }
        results
    }

    /// The warnings of [`RefactoringDetector::analyze_snapshot`], running only
    /// warning-level checks without computing suggestions or syntax-tree nesting.
    pub fn warnings(&self, file: &FileSnapshot) -> Vec<Refactoring> {
        let normalized = file.content.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let hash_comments = uses_hash_comments(&file.path);
        let mut results = Vec::new();
        check_dead_code(&lines, &mut results);
        if !file.symbols.is_empty() {
            check_god_object_snapshot(file, &mut results);
        } else {
            check_god_object(&lines, &mut results);
        }
        if functions_of(file).next().is_some() {
            check_cyclomatic_complexity(function_complexity(file), &mut results);
        } else {
            check_cyclomatic_complexity(complexity_of(&lines, hash_comments), &mut results);
        }
        if !crate::parser::is_test_path(&file.path) {
            check_duplicate_code(&lines, hash_comments, &mut results);
        }
        results.retain(|r| r.severity == "warning");
        results.sort_by_key(|r| (r.line, r.title));
        results
    }

    fn analyze_parsed(&self, file: &FileSnapshot, include_nesting: bool) -> Vec<Refactoring> {
        let hash_comments = uses_hash_comments(&file.path);
        let normalized = file.content.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut results = Vec::new();
        let mut in_block = false;
        let check_null = matches!(file.language.as_str(), "js" | "ts");

        for (index, line) in lines.iter().enumerate() {
            let (is_comment, next_block) =
                classify_comment_line_for(line.trim(), in_block, hash_comments);
            in_block = next_block;
            if is_comment {
                continue;
            }
            if LONG_PARAMETER_LIST.is_match(line) {
                results.push(Refactoring {
                    kind: "maintainability",
                    severity: "suggestion",
                    title: "Long Parameter List",
                    description: "Consider grouping parameters into a struct or options object"
                        .to_string(),
                    line: index + 1,
                });
            }
            if check_null && has_guarded_access(line) {
                results.push(Refactoring {
                    kind: "null safety",
                    severity: "suggestion",
                    title: "Explicit Null Check",
                    description: "The check and the access can be one optional chain (?.)"
                        .to_string(),
                    line: index + 1,
                });
            }
        }

        check_dead_code(&lines, &mut results);
        if include_nesting {
            check_deep_nesting(&lines, &mut results);
        }
        if !file.symbols.is_empty() {
            check_god_object_snapshot(file, &mut results);
        } else {
            check_god_object(&lines, &mut results);
        }
        if functions_of(file).next().is_some() {
            check_cyclomatic_complexity(function_complexity(file), &mut results);
        } else {
            check_cyclomatic_complexity(complexity_of(&lines, hash_comments), &mut results);
        }
        if !crate::parser::is_test_path(&file.path) {
            check_duplicate_code(&lines, hash_comments, &mut results);
        }
        check_branch_density(&lines, &mut results);

        results.sort_by_key(|r| (r.line, r.title));
        results
    }

    /// Hints ordered by line, then title.
    pub fn analyze_file(&self, content: &str) -> Vec<Refactoring> {
        let normalized = content.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut results = Vec::new();
        let mut in_block = false;

        for (index, line) in lines.iter().enumerate() {
            let (is_comment, next_block) = classify_comment_line_for(line.trim(), in_block, true);
            in_block = next_block;
            if is_comment {
                continue;
            }
            if LONG_PARAMETER_LIST.is_match(line) {
                results.push(Refactoring {
                    kind: "maintainability",
                    severity: "suggestion",
                    title: "Long Parameter List",
                    description: "Consider grouping parameters into a struct or options object"
                        .to_string(),
                    line: index + 1,
                });
            }
            if has_guarded_access(line) {
                results.push(Refactoring {
                    kind: "null safety",
                    severity: "suggestion",
                    title: "Explicit Null Check",
                    description: "The check and the access can be one optional chain (?.)"
                        .to_string(),
                    line: index + 1,
                });
            }
        }

        check_dead_code(&lines, &mut results);
        check_deep_nesting(&lines, &mut results);
        check_god_object(&lines, &mut results);
        check_cyclomatic_complexity(complexity_of(&lines, true), &mut results);
        check_duplicate_code(&lines, true, &mut results);
        check_branch_density(&lines, &mut results);

        results.sort_by_key(|r| (r.line, r.title));
        results
    }

    /// Each hint on one line.
    pub fn get_suggestions(&self, refactorings: &[Refactoring]) -> Vec<String> {
        refactorings
            .iter()
            .map(|r| {
                format!(
                    "[{}] {}: {} (line {})",
                    r.severity, r.title, r.description, r.line
                )
            })
            .collect()
    }

    /// The hints grouped by severity.
    pub fn generate_report(&self, refactorings: &[Refactoring]) -> String {
        if refactorings.is_empty() {
            return "No refactoring opportunities detected.".to_string();
        }
        let mut out = String::from("Refactoring suggestions:\n\n");
        for severity in ["warning", "suggestion", "info"] {
            let items: Vec<&Refactoring> = refactorings
                .iter()
                .filter(|r| r.severity == severity)
                .collect();
            if items.is_empty() {
                continue;
            }
            out.push_str(&format!(
                "[{}] ({})\n",
                severity.to_uppercase(),
                items.len()
            ));
            for r in items {
                out.push_str(&format!(
                    "  - {} (line {}): {}\n",
                    r.title, r.line, r.description
                ));
            }
            out.push('\n');
        }
        out
    }
}

/// Checks whether a guarded property read (`x !== null && x.y`) can legally be
/// replaced with optional chaining (`x?.y`), skipping assignment/mutation LHS
/// targets (`x !== null && x.y = 1`, `x.y++`) where `x?.y = ...` is invalid JS/TS.
fn has_guarded_access(line: &str) -> bool {
    GUARDED_ACCESS.captures_iter(line).any(|found| {
        let Some(whole) = found.get(0) else {
            return false;
        };
        let valid_access = found[2]
            .strip_prefix(&found[1])
            .is_some_and(|rest| rest.starts_with('.'));
        if !valid_access {
            return false;
        }
        let after = line[whole.end()..].trim_start();
        let is_mutation = (after.starts_with('=') && !after.starts_with("=="))
            || after.starts_with("+=")
            || after.starts_with("-=")
            || after.starts_with("*=")
            || after.starts_with("/=")
            || after.starts_with("??=")
            || after.starts_with("||=")
            || after.starts_with("&&=")
            || after.starts_with("++")
            || after.starts_with("--");
        !is_mutation
    })
}

fn check_dead_code(lines: &[&str], results: &mut Vec<Refactoring>) {
    for (index, pair) in lines.windows(2).enumerate() {
        let current = pair[0].trim();
        let next = pair[1].trim();
        let returns = matches!(
            current,
            "return" | "return nil" | "return false" | "return true"
        );
        let code_follows = !next.is_empty()
            && !["//", "#", "}", "case ", "default:"]
                .iter()
                .any(|prefix| next.starts_with(prefix));
        if returns && code_follows && indentation(pair[1]) >= indentation(pair[0]) {
            results.push(Refactoring {
                kind: "dead code",
                severity: "warning",
                title: "Unreachable Code",
                description: "Code after return statement may be unreachable".to_string(),
                line: index + 2,
            });
        }
    }
}

const DEEPLY_NESTED: &str = "Deeply Nested Code";

fn deeply_nested((line, depth): (usize, usize)) -> Refactoring {
    Refactoring {
        kind: "complexity",
        severity: "suggestion",
        title: DEEPLY_NESTED,
        description: format!(
            "Control flow reaches {depth} nested levels; consider early returns or extracting helper functions"
        ),
        line,
    }
}

fn check_deep_nesting(lines: &[&str], results: &mut Vec<Refactoring>) {
    results.extend(detect_deep_nesting(lines, 5).into_iter().map(deeply_nested));
}

/// Reports long types or crowded files using exact parsed symbol spans.
fn check_god_object_snapshot(file: &FileSnapshot, results: &mut Vec<Refactoring>) {
    let god_object = |description, line| Refactoring {
        kind: "complexity",
        severity: "warning",
        title: "Potential God Object",
        description,
        line,
    };
    let mut found_type = false;
    let mut functions = 0usize;
    for symbol in &file.symbols {
        match symbol.kind.as_str() {
            "class" | "struct" | "interface" | "trait" | "enum" | "record" | "protocol"
            | "object" | "actor" => {
                let start = symbol.location.line;
                let end = symbol.location.end_line.max(start);
                let span = end - start + 1;
                if span > 200 {
                    found_type = true;
                    results.push(god_object(
                        format!(
                            "Type/class `{}` spans {span} lines (>200); consider splitting responsibilities",
                            symbol.qualified_name()
                        ),
                        start,
                    ));
                }
            }
            "function" | "method" | "async_function" | "async_method" => {
                functions += 1;
            }
            _ => {}
        }
    }
    if functions > 25 && !found_type {
        results.push(god_object(
            format!(
                "File defines {functions} functions/methods (>25); consider splitting into focused modules"
            ),
            1,
        ));
    }
}

/// Reports long types, or else a file with very many functions.
fn check_god_object(lines: &[&str], results: &mut Vec<Refactoring>) {
    let god_object = |description, line| Refactoring {
        kind: "complexity",
        severity: "warning",
        title: "Potential God Object",
        description,
        line,
    };
    let mut functions = 0;
    let mut found_type = false;
    let mut types = Vec::new();
    for (start, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if is_brace_function(trimmed) || is_python_function(trimmed) {
            functions += 1;
        }
        if TYPE_BLOCK_START.is_match(line) && brace_delta(line).0 > 0 {
            types.push(start);
        }
    }
    for (start, end) in block_ends(lines, &types) {
        let span = end - start + 1;
        if span > 200 {
            found_type = true;
            results.push(god_object(
                format!(
                    "Type/class spans {span} lines (>200); consider splitting responsibilities"
                ),
                start + 1,
            ));
        }
    }
    if functions > 25 && !found_type {
        results.push(god_object(
            format!(
                "File defines {functions} functions/methods (>25); consider splitting into focused modules"
            ),
            1,
        ));
    }
}

/// For each of the `starts`, which are in order, the line that closes the
/// braces opened from it on, or the last line. One pass for all of them:
/// searching from each is quadratic in nested blocks.
fn block_ends(lines: &[&str], starts: &[usize]) -> Vec<(usize, usize)> {
    if starts.is_empty() {
        return Vec::new();
    }
    // The braces open after each line.
    let mut depth = 0i64;
    let depths: Vec<i64> = lines
        .iter()
        .map(|line| {
            let (open, close) = brace_delta(line);
            depth += open as i64 - close as i64;
            depth
        })
        .collect();
    let mut ends = Vec::with_capacity(starts.len());
    // Going back from the end: the line reached and each later line that is
    // less deep than all those before it, nearest last.
    let mut lower: Vec<usize> = Vec::new();
    let mut reached = lines.len();
    for &start in starts.iter().rev() {
        while reached > start {
            reached -= 1;
            while lower
                .last()
                .is_some_and(|&at| depths[at] >= depths[reached])
            {
                lower.pop();
            }
            lower.push(reached);
        }
        let outside = start.checked_sub(1).map_or(0, |before| depths[before]);
        // `depths` rises along `lower`; the last one not above `outside`.
        let closed = lower.partition_point(|&at| depths[at] <= outside);
        let end = closed.checked_sub(1).map_or(lines.len() - 1, |i| lower[i]);
        ends.push((start, end));
    }
    ends.reverse();
    ends
}

fn complexity_of(lines: &[&str], hash_comments: bool) -> Vec<FunctionComplexity> {
    let mut results = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let trimmed = lines[start].trim();
        let end = if is_python_function(trimmed) {
            python_body_end(lines, start) - 1
        } else if is_brace_function(trimmed) {
            let mut depth = 0i64;
            let mut seen = false;
            let mut end = start;
            while end < lines.len() {
                let (open, close) = brace_delta(lines[end]);
                seen |= open > 0;
                depth += open as i64 - close as i64;
                if seen && depth <= 0 {
                    break;
                }
                end += 1;
            }
            end.min(lines.len() - 1)
        } else {
            start += 1;
            continue;
        };

        let mut complexity = 1;
        let mut in_block = false;
        for line in &lines[start + 1..=end] {
            let (is_comment, next_block) =
                classify_comment_line_for(line.trim(), in_block, hash_comments);
            in_block = next_block;
            if !is_comment {
                complexity += DECISION
                    .find_iter(&strip_strings_and_comment_for(line, hash_comments))
                    .count();
            }
        }
        results.push(FunctionComplexity {
            start_line: start + 1,
            end_line: end + 1,
            complexity,
        });
        start = end + 1;
    }
    results
}

const HIGH_COMPLEXITY: &str = "High Cyclomatic Complexity";

fn check_cyclomatic_complexity(functions: Vec<FunctionComplexity>, results: &mut Vec<Refactoring>) {
    for function in functions {
        let complexity = function.complexity;
        if complexity > 15 {
            results.push(Refactoring {
                kind: "complexity",
                severity: if complexity > 25 {
                    "warning"
                } else {
                    "suggestion"
                },
                title: HIGH_COMPLEXITY,
                description: format!(
                    "Function has cyclomatic complexity {complexity} (>15); consider decomposing branches"
                ),
                line: function.start_line,
            });
        }
    }
}

/// Whether a line, without its strings, calls, assigns or branches.
fn does_something(line: &str) -> bool {
    const STARTS: [&str; 7] = [
        "if ", "for ", "while ", "return ", "switch ", "case ", "await ",
    ];
    line.contains(['(', '=']) || STARTS.iter().any(|start| line.starts_with(start))
}

/// Reports up to five blocks of lines that repeat an earlier block.
fn check_duplicate_code(lines: &[&str], hash_comments: bool, results: &mut Vec<Refactoring>) {
    const WINDOW: usize = 6;
    let mut cleaned: Vec<(usize, String)> = Vec::new();
    let mut in_block = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let (is_comment, next_block) = classify_comment_line_for(trimmed, in_block, hash_comments);
        in_block = next_block;
        if is_comment || matches!(trimmed, "" | "{" | "}" | ");") {
            continue;
        }
        // Collapse whitespace for structural matching.
        let code = strip_strings_and_comment_for(trimmed, hash_comments);
        let normalized = code.split_whitespace().collect::<Vec<_>>().join(" ");
        // A name, a type parameter, or a field of a table on its own repeats
        // wherever such lists do.
        if normalized.len() >= 8 {
            cleaned.push((index + 1, normalized));
        }
    }
    if cleaned.len() < WINDOW * 2 {
        return;
    }

    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut reported = 0;
    let mut index = 0;
    while index + WINDOW <= cleaned.len() {
        // Lines that do something: a block of data or types repeating is no
        // helper waiting to be written.
        let doing = cleaned[index..index + WINDOW]
            .iter()
            .filter(|(_, text)| does_something(text))
            .count();
        if doing < WINDOW / 2 {
            index += 1;
            continue;
        }
        let key: String = cleaned[index..index + WINDOW]
            .iter()
            .flat_map(|(_, text)| [text.as_str(), "\n"])
            .collect();
        let line = cleaned[index].0;
        match seen.get(&key) {
            Some(&first) => {
                if line - first >= WINDOW {
                    results.push(Refactoring {
                        kind: "duplication",
                        severity: "warning",
                        title: "Potential Duplicate Code",
                        description: format!(
                            "Block matches lines near {first}; consider extracting a shared helper"
                        ),
                        line,
                    });
                    reported += 1;
                    index += WINDOW - 1;
                    if reported >= 5 {
                        break;
                    }
                }
            }
            None => {
                seen.insert(key, line);
            }
        }
        index += 1;
    }
}

fn check_branch_density(lines: &[&str], results: &mut Vec<Refactoring>) {
    let branches = lines
        .iter()
        .filter(|line| {
            let trimmed = line.trim();
            ["if ", "else ", "for ", "switch ", "case ", "default:"]
                .iter()
                .any(|prefix| trimmed.starts_with(prefix))
        })
        .count();
    if branches > 40 && branches * 6 > lines.len() {
        results.push(Refactoring {
            kind: "complexity",
            severity: "suggestion",
            title: "High Branch Density",
            description: format!(
                "{branches} branches in {} lines; consider splitting conditional logic into smaller functions",
                lines.len()
            ),
            line: 1,
        });
    }
}
