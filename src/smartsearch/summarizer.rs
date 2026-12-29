//! A short description of one file that claims only what its path, symbols,
//! and words support.

use serde::Serialize;

use super::semantic::{Evidence, MIN_CONTENT_KEYWORDS};
use super::{lower, SemanticSearch};
use crate::model::Symbol;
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

    /// Summarizes a file; `imports` and `exports` come from the index.
    pub fn summarize_file(
        &self,
        file_path: &str,
        content: &str,
        imports: &[String],
        exports: &[String],
    ) -> FileSummary {
        let line_count = content.split('\n').count();
        let evidence = SemanticSearch::new().detect(file_path, content);
        let concepts: Vec<&'static str> = evidence.iter().map(|e| e.name).collect();
        let symbols =
            parse_source(file_path, content.as_bytes()).map_or_else(Vec::new, |r| r.symbols);
        FileSummary {
            file_path: file_path.to_string(),
            language: language_from_path(file_path),
            purpose: purpose(file_path, &evidence, &symbols),
            main_features: features(&evidence, &symbols),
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

/// Claims a role only when the path or the entry point shows it.
fn purpose(file_path: &str, evidence: &[Evidence], symbols: &[Symbol]) -> String {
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
        None => String::new(),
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
    // From the last dot anywhere in the path.
    let extension = path
        .rfind('.')
        .map_or(String::new(), |at| lower(&path[at..]));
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
