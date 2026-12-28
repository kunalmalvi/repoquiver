//! Refactoring hints and complexity estimates for one file.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use super::lines::{
    brace_delta, classify_comment_line, detect_deep_nesting, indentation, is_brace_function,
    is_python_function, python_body_end, strip_strings_and_comment,
};
use super::re2;

static LONG_PARAMETER_LIST: LazyLock<Regex> =
    LazyLock::new(|| re2(r"(?:func|function|def|fn)\s+(?:\([^)]*\)\s*)?\w+\s*\(([^)]{70,})\)"));
static EXPLICIT_NULL: LazyLock<Regex> = LazyLock::new(|| re2(r"if\s*\(?.*[!=]==?\s*null\b"));
static TYPE_BLOCK_START: LazyLock<Regex> = LazyLock::new(|| {
    re2(concat!(
        r"^\s*(?:export\s+)?(?:public\s+|private\s+|protected\s+)?",
        r"(?:abstract\s+|final\s+|sealed\s+|pub(?:\([^)]*\))?\s+)?",
        r"(?:class|struct|interface|type\s+\w+\s+struct)\b"
    ))
});
static DECISION: LazyLock<Regex> =
    LazyLock::new(|| re2(r"\b(if|else\s+if|elif|for|while|case|catch|except)\b|&&|\|\|"));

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

/// Estimates the cyclomatic complexity of each function in a file.
pub fn compute_cyclomatic_complexity(content: &str) -> Vec<FunctionComplexity> {
    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    complexity_of(&lines)
}

/// Finds refactoring opportunities.
#[derive(Clone, Copy, Debug, Default)]
pub struct RefactoringDetector;

impl RefactoringDetector {
    pub fn new() -> Self {
        Self
    }

    /// Hints ordered by line, then title.
    pub fn analyze_file(&self, content: &str) -> Vec<Refactoring> {
        let normalized = content.replace("\r\n", "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut results = Vec::new();
        let mut in_block = false;

        for (index, line) in lines.iter().enumerate() {
            let (is_comment, next_block) = classify_comment_line(line.trim(), in_block);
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
            if EXPLICIT_NULL.is_match(line) {
                results.push(Refactoring {
                    kind: "null safety",
                    severity: "suggestion",
                    title: "Explicit Null Check",
                    description: "Consider using optional chaining or Option/Result types for safer null handling"
                        .to_string(),
                    line: index + 1,
                });
            }
        }

        check_dead_code(&lines, &mut results);
        check_deep_nesting(&lines, &mut results);
        check_god_object(&lines, &mut results);
        check_cyclomatic_complexity(&lines, &mut results);
        check_duplicate_code(&lines, &mut results);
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

fn check_deep_nesting(lines: &[&str], results: &mut Vec<Refactoring>) {
    for (line, depth) in detect_deep_nesting(lines, 5) {
        results.push(Refactoring {
            kind: "complexity",
            severity: "suggestion",
            title: "Deeply Nested Code",
            description: format!(
                "Control flow reaches {depth} nested levels; consider early returns or extracting helper functions"
            ),
            line,
        });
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

fn complexity_of(lines: &[&str]) -> Vec<FunctionComplexity> {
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
            let (is_comment, next_block) = classify_comment_line(line.trim(), in_block);
            in_block = next_block;
            if !is_comment {
                complexity += DECISION.find_iter(&strip_strings_and_comment(line)).count();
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

fn check_cyclomatic_complexity(lines: &[&str], results: &mut Vec<Refactoring>) {
    for function in complexity_of(lines) {
        let complexity = function.complexity;
        if complexity > 15 {
            results.push(Refactoring {
                kind: "complexity",
                severity: if complexity > 25 {
                    "warning"
                } else {
                    "suggestion"
                },
                title: "High Cyclomatic Complexity",
                description: format!(
                    "Function has cyclomatic complexity {complexity} (>15); consider decomposing branches"
                ),
                line: function.start_line,
            });
        }
    }
}

/// Reports up to five blocks of lines that repeat an earlier block.
fn check_duplicate_code(lines: &[&str], results: &mut Vec<Refactoring>) {
    const WINDOW: usize = 6;
    let mut cleaned: Vec<(usize, String)> = Vec::new();
    let mut in_block = false;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let (is_comment, next_block) = classify_comment_line(trimmed, in_block);
        in_block = next_block;
        if is_comment || matches!(trimmed, "" | "{" | "}" | ");") {
            continue;
        }
        // Collapse whitespace for structural matching.
        let code = strip_strings_and_comment(trimmed);
        let normalized = code.split_whitespace().collect::<Vec<_>>().join(" ");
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
