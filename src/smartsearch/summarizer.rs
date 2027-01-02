//! A short description of one file that claims only what its path, symbols,
//! and words support.

use serde::Serialize;

use super::semantic::{Evidence, MIN_CONTENT_KEYWORDS};
use super::{lower, SemanticSearch};
use crate::model::{FileSnapshot, Symbol};
use crate::parser::{is_test_path, parse_source};

#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct FileSummary {
    pub file_path: String,
    pub language: &'static str,
    pub purpose: String,
    pub main_features: Vec<String>,
    pub concepts: Vec<&'static str>,
    pub dependencies: Vec<String>,
    pub exports: Vec<String>,
    /// "simple", "moderate", or "complex".
    pub complexity: &'static str,
    pub line_count: usize,
}

/// Builds [`FileSummary`] values.
#[derive(Clone, Copy, Debug, Default)]
pub struct Summarizer;

impl Summarizer {
    pub fn new() -> Self {
        Self
    }

    /// Summarizes an already-parsed [`FileSnapshot`] without re-running tree-sitter.
    pub fn summarize_snapshot(&self, file: &FileSnapshot) -> FileSummary {
        self.summarize_parts(
            &file.path,
            &file.content,
            &file.imports,
            &file.exports,
            &file.symbols,
        )
    }

    /// Summarizes a file; `imports` and `exports` come from the index.
    pub fn summarize_file(
        &self,
        file_path: &str,
        content: &str,
        imports: &[String],
        exports: &[String],
    ) -> FileSummary {
        let symbols =
            parse_source(file_path, content.as_bytes()).map_or_else(Vec::new, |r| r.symbols);
        self.summarize_parts(file_path, content, imports, exports, &symbols)
    }

    fn summarize_parts(
        &self,
        file_path: &str,
        content: &str,
        imports: &[String],
        exports: &[String],
        symbols: &[Symbol],
    ) -> FileSummary {
        let line_count = content.split('\n').count();
        let evidence = SemanticSearch::new().detect(file_path, content);
        let concepts: Vec<&'static str> = evidence.iter().map(|e| e.name).collect();
        FileSummary {
            file_path: file_path.to_string(),
            language: language_from_path(file_path),
            purpose: purpose(file_path, content, &evidence, symbols),
            main_features: features(&evidence, symbols),
            complexity: complexity(line_count, imports.len(), exports.len(), concepts.len()),
            concepts,
            dependencies: imports.to_vec(),
            exports: exports.to_vec(),
            line_count,
        }
    }

    pub fn generate_quick_summary(&self, summary: &FileSummary) -> String {
        let mut output = format!(
            "File: {}\nLanguage: {} | Lines: {}\nStructure: {} (from size, imports, exports and topics, not code complexity)\n\n",
            summary.file_path, summary.language, summary.line_count, summary.complexity,
        );
        if !summary.purpose.is_empty() {
            output.push_str(&format!("Purpose: {}\n\n", summary.purpose));
        }
        if !summary.main_features.is_empty() {
            output.push_str("Features:\n");
            for feature in &summary.main_features {
                output.push_str(&format!("  - {feature}\n"));
            }
            output.push('\n');
        }
        if !summary.concepts.is_empty() {
            output.push_str(&format!(
                "Detected concepts: {}\n",
                summary.concepts.join(", ")
            ));
        }
        output
    }
}

/// The role a file's path points to.
fn concept_purpose(concept: &str) -> Option<&'static str> {
    Some(match concept {
        "api" => "API endpoint/handler module",
        "database" => "Data access/repository layer",
        "authentication" => "Authentication/authorization module",
        "config" => "Configuration module",
        "cache" => "Caching layer",
        "message_queue" => "Message queue/event handling",
        _ => return None,
    })
}

/// Extracts a concise leading module docstring or file-level doc comment
/// (`//!`, Python `"""..."""`, or leading `/** ... */`), if present.
fn module_docstring(content: &str) -> Option<String> {
    let mut lines = content
        .lines()
        .skip_while(|l| {
            let t = l.trim();
            t.is_empty() || t.starts_with("#!") || t.starts_with("# -*-")
        })
        .peekable();
    let first = lines.peek()?.trim();
    let raw = if first.starts_with("//!") {
        let mut parts = Vec::new();
        for line in lines.take(4) {
            let Some(rest) = line.trim().strip_prefix("//!") else {
                break;
            };
            let rest = rest.trim();
            if rest.is_empty() {
                break;
            }
            parts.push(rest);
        }
        parts.join(" ")
    } else if first.starts_with("\"\"\"") || first.starts_with("'''") {
        let quote = &first[..3];
        let rest = &first[3..];
        if let Some((single, _)) = rest.split_once(quote) {
            single.trim().to_string()
        } else {
            let mut parts = Vec::new();
            if !rest.trim().is_empty() {
                parts.push(rest.trim());
            }
            lines.next();
            for line in lines.take(4) {
                let t = line.trim();
                if let Some((head, _)) = t.split_once(quote) {
                    if !head.trim().is_empty() {
                        parts.push(head.trim());
                    }
                    break;
                }
                if t.is_empty() {
                    break;
                }
                parts.push(t);
            }
            parts.join(" ")
        }
    } else if first.starts_with("/**") {
        let mut parts = Vec::new();
        let rest = first
            .trim_start_matches("/**")
            .trim_end_matches("*/")
            .trim();
        if !rest.is_empty() {
            parts.push(rest);
        }
        if !first.contains("*/") {
            lines.next();
            for line in lines.take(4) {
                let t = line.trim();
                if t.starts_with("*/") {
                    break;
                }
                let cleaned = t.trim_start_matches('*').trim_end_matches("*/").trim();
                if cleaned.is_empty() || cleaned.starts_with('@') {
                    break;
                }
                parts.push(cleaned);
                if t.contains("*/") {
                    break;
                }
            }
        }
        parts.join(" ")
    } else {
        return None;
    };
    let clean = raw.trim();
    if clean.len() < 8
        || clean.to_ascii_lowercase().contains("copyright")
        || clean.to_ascii_lowercase().contains("license")
        || clean.to_ascii_lowercase().contains("spdx-")
    {
        return None;
    }
    let redacted = super::redact_secrets(clean);
    let text = redacted.as_deref().unwrap_or(clean);
    let mut chars = text.chars();
    let capped: String = chars.by_ref().take(160).collect();
    if chars.next().is_some() {
        Some(format!("{capped}..."))
    } else {
        Some(capped)
    }
}

/// Claims a role only when the path, entry point, or leading module doc shows it.
fn purpose(file_path: &str, content: &str, evidence: &[Evidence], symbols: &[Symbol]) -> String {
    if is_test_path(file_path) {
        return "Test code".to_string();
    }
    if file_path.ends_with(".go")
        && symbols
            .iter()
            .any(|s| s.name == "main" && s.kind == "function")
    {
        return "Main application entry point".to_string();
    }
    match evidence.iter().find(|item| item.from_path) {
        Some(item) => {
            let label = concept_purpose(item.name).map_or_else(
                || format!("{} module", item.name.replace('_', " ")),
                str::to_string,
            );
            format!("{label} (suggested by its path)")
        }
        None => module_docstring(content).unwrap_or_default(),
    }
}

fn features(evidence: &[Evidence], symbols: &[Symbol]) -> Vec<String> {
    let mut functions = 0;
    let mut types = 0;
    for symbol in symbols {
        match symbol.kind.as_str() {
            "function" | "method" | "async_function" | "async_method" | "rpc" => functions += 1,
            "class" | "struct" | "interface" | "type" | "enum" | "trait" | "record"
            | "protocol" | "object" | "message" | "actor" => types += 1,
            _ => {}
        }
    }
    let mut features = Vec::new();
    if functions > 0 {
        features.push(format!("{functions} function(s)"));
    }
    if types > 0 {
        features.push(format!("{types} type(s) defined"));
    }
    for item in evidence {
        if item.keywords.len() >= MIN_CONTENT_KEYWORDS {
            features.push(format!(
                "Uses {} terms: {}",
                item.name.replace('_', " "),
                item.keywords.join(", ")
            ));
        }
    }
    if features.is_empty() {
        features.push("No functions or types found".to_string());
    }
    features
}

fn complexity(lines: usize, imports: usize, exports: usize, concepts: usize) -> &'static str {
    // Points for each threshold exceeded.
    let points = |value: usize, thresholds: [usize; 3]| {
        thresholds.iter().filter(|&&limit| value > limit).count()
    };
    let concept_points = match concepts {
        0 => 0,
        1..=2 => 1,
        3..=4 => 2,
        _ => 3,
    };
    let score = points(lines, [100, 200, 500])
        + points(imports, [5, 10, 20])
        + points(exports, [5, 10, 20])
        + concept_points;
    match score {
        8.. => "complex",
        4.. => "moderate",
        _ => "simple",
    }
}

fn language_from_path(path: &str) -> &'static str {
    let extension = lower(crate::util::ext(path));
    match extension.as_str() {
        ".go" => "Go",
        ".js" | ".mjs" | ".cjs" => "JavaScript",
        ".ts" | ".mts" | ".cts" => "TypeScript",
        ".jsx" => "React (JSX)",
        ".tsx" => "React (TSX)",
        ".vue" => "Vue",
        ".svelte" => "Svelte",
        ".py" => "Python",
        ".rs" => "Rust",
        ".java" => "Java",
        ".rb" => "Ruby",
        ".php" => "PHP",
        ".cs" => "C#",
        ".cpp" | ".cc" | ".cxx" | ".hpp" | ".hh" => "C++",
        ".c" | ".h" => "C",
        ".swift" => "Swift",
        ".kt" | ".kts" => "Kotlin",
        ".proto" => "Protobuf",
        ".graphql" | ".gql" => "GraphQL",
        ".sql" => "SQL",
        _ => "Unknown",
    }
}
