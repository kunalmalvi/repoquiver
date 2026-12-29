//! Static analysis of single files: findings, refactoring hints, concepts,
//! summaries, and context advice. Everything here is lexical.

mod advisor;
mod calls;
mod lines;
mod pattern;
mod refactor;
mod secrets;
mod semantic;
mod summarizer;

pub use advisor::{ContextAdvisor, ContextSuggestion};
pub(crate) use pattern::redact_secrets;
pub use pattern::{PatternDetector, PatternMatch};
pub use refactor::{
    compute_cyclomatic_complexity, function_complexity, FunctionComplexity, Refactoring,
    RefactoringDetector,
};
pub use semantic::{CodeConcept, SemanticSearch, CONCEPTS};
pub use summarizer::{FileSummary, Summarizer};

use regex::Regex;

/// Compiles a pattern written for RE2, where `\s`, `\w`, and `\b` are ASCII.
/// `\s` there also leaves out the vertical tab.
fn re2(pattern: &str) -> Regex {
    let mut out = String::with_capacity(pattern.len());
    let mut in_class = false;
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match (chars.next(), in_class) {
                (Some('s'), false) => out.push_str(r"[\t\n\f\r ]"),
                (Some('s'), true) => out.push_str(r"\t\n\f\r "),
                (Some('w'), false) => out.push_str("[0-9A-Za-z_]"),
                (Some('w'), true) => out.push_str("0-9A-Za-z_"),
                (Some('b'), false) => out.push_str(r"(?-u:\b)"),
                (Some(escaped), _) => out.extend(['\\', escaped]),
                (None, _) => out.push('\\'),
            },
            _ => {
                in_class = match c {
                    '[' => true,
                    ']' => false,
                    _ => in_class,
                };
                out.push(c);
            }
        }
    }
    Regex::new(&out).expect("valid pattern")
}

/// Lower-cases one character for one, without context: "İ" becomes a plain "i"
/// and a final "Σ" becomes "σ".
fn lower(text: &str) -> String {
    text.chars()
        .map(|c| c.to_lowercase().next().unwrap_or(c))
        .collect()
}

#[cfg(test)]
mod tests;
