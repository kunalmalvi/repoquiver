//! Token tools and static analysis of files.

use crate::smartsearch::PatternDetector;
use crate::smartsearch::RefactoringDetector;
use crate::smartsearch::SemanticSearch;
use crate::smartsearch::Summarizer;
use crate::token::CodeCompressor;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;

use chrono::SecondsFormat;

use super::navigation::{format_results, line_range};
use super::{limited_query, truncate};
use crate::indexer::{SearchOptions, WeightedTerm};
use crate::mcp::args::{self, Args};
use crate::mcp::{Runtime, ToolResult};
use crate::model::FileSnapshot;
use crate::smartsearch::PatternMatch;
use crate::util::quote;

pub(crate) fn estimate_tokens(_: &Runtime, args: &Args) -> ToolResult {
    if let Err(e) = args::require(args, &["text"]) {
        return ToolResult::error(e);
    }
    let text = args::raw(args, "text");
    ToolResult::text(format!(
        "Estimated tokens: {} (characters: {}). Fast estimate fitted to common tokenizers; not exact for any model.",
        CodeCompressor::new().estimate_tokens(text),
        text.chars().count()
    ))
}

pub(crate) fn optimize_context(_: &Runtime, args: &Args) -> ToolResult {
    if let Err(e) = args::require(args, &["text"]) {
        return ToolResult::error(e);
    }
    let text = args::raw(args, "text");
    let max_tokens = args::bounded(args, "max_tokens", 32000, 1, 200_000);
    let level = args::string(args, "level", "medium");
    if !["low", "medium", "high"].contains(&level) {
        return ToolResult::error("level must be one of: low, medium, high");
    }
    let compressor = CodeCompressor::new();
    let optimized = compressor.optimize_text(text, max_tokens, level);
    let before = compressor.estimate_tokens(text);
    let after = compressor.estimate_tokens(&optimized);
    let savings = if before > 0 {
        (before as f64 - after as f64) / before as f64 * 100.0
    } else {
        0.0
    };
    let note = if compressor.estimate_tokens(&compressor.compress(text, level)) > max_tokens {
        " (truncated to fit the budget)"
    } else {
        ""
    };
    // Not capped: the budget bounds it.
    ToolResult {
        text: format!("Original: ~{before} tokens\nOptimized: ~{after} tokens{note}\nBudget: {max_tokens} tokens\nSavings: {savings:.1}%\n\n{optimized}"),
        is_error: false,
    }
}

pub(crate) fn get_token_stats(runtime: &Runtime, _: &Args) -> ToolResult {
    let index = match runtime.fresh_index() {
        Ok(index) => index,
        Err(e) => return ToolResult::error(e),
    };
    let stats = index.stats();
    let status = index.status();
    let mut out = format!("Index for {}\n\n", status.root.display());
    let _ = writeln!(
        out,
        "Indexed files: {}\nSource size: {} KiB\nEstimated tokens (all files): ~{} (estimate)",
        stats.files,
        stats.total_bytes >> 10,
        stats.total_tokens
    );
    if !stats.languages.is_empty() {
        let mut languages: Vec<String> = stats
            .languages
            .iter()
            .map(|(language, count)| format!("{language} {count}"))
            .collect();
        languages.sort();
        let _ = writeln!(out, "Languages: {}", languages.join(", "));
    }
    if !stats.largest.is_empty() {
        out.push_str("\nLargest files:\n");
        for file in &stats.largest {
            let _ = writeln!(out, "  - {} (~{} tokens)", file.path, file.tokens);
        }
    }
    if let Some(scan) = status.last_scan {
        let _ = writeln!(
            out,
            "\nLast full scan: {}",
            scan.to_rfc3339_opts(SecondsFormat::Secs, true)
        );
    }
    let persistence = if status.persistent {
        "persistent on disk".to_string()
    } else {
        format!("DEGRADED memory-only ({})", status.persist_reason)
    };
    let _ = writeln!(out, "Persistence: {persistence}");
    ToolResult::text(out)
}

/// The indexed imports and exports of a file.
fn metadata(file: Option<&Arc<FileSnapshot>>) -> (&[String], &[String]) {
    file.map_or((&[], &[]), |f| (&f.imports, &f.exports))
}

fn indexed(runtime: &Runtime, path: &Path) -> Option<Arc<FileSnapshot>> {
    runtime.indexer.get_file_info(&path.to_string_lossy())
}

/// Reads the `file_path` argument's file.
fn target_file(
    runtime: &Runtime,
    args: &Args,
) -> Result<(std::path::PathBuf, String, String), ToolResult> {
    args::require(args, &["file_path"]).map_err(ToolResult::error)?;
    // What the index knows about the file has to be as current as its text.
    runtime.fresh_index().map_err(ToolResult::error)?;
    runtime
        .read_file(args::string(args, "file_path", ""))
        .map_err(|e| ToolResult::error(format!("Failed to read file: {e}")))
}

pub(super) fn format_matches(matches: &[PatternMatch]) -> String {
    if matches.is_empty() {
        return "No obvious issues detected.\n".to_string();
    }
    let mut categories: BTreeMap<&str, Vec<&PatternMatch>> = BTreeMap::new();
    for found in matches {
        categories.entry(found.category).or_default().push(found);
    }
    let mut out = String::new();
    for (category, found) in categories {
        let _ = writeln!(out, "=== {category} ({}) ===", found.len());
        for item in found.iter().take(50) {
            let _ = writeln!(
                out,
                "  [{}] line {} {}: {}",
                item.severity,
                item.line,
                item.pattern,
                truncate(&item.content, 160)
            );
        }
        if found.len() > 50 {
            let _ = writeln!(out, "  ... {} more", found.len() - 50);
        }
        out.push('\n');
    }
    out
}

pub(crate) fn analyze_code(runtime: &Runtime, args: &Args) -> ToolResult {
    let (absolute, relative, content) = match target_file(runtime, args) {
        Ok(file) => file,
        Err(reply) => return reply,
    };
    let file = indexed(runtime, &absolute);
    let (imports, exports) = metadata(file.as_ref());
    let mut out = format!("Analysis for: {relative}\n\n");
    if args::flag(args, "include_summary", true) {
        let summarizer = Summarizer::new();
        let summary = summarizer.summarize_file(&relative, &content, imports, exports);
        out.push_str(&summarizer.generate_quick_summary(&summary));
        out.push('\n');
    }
    if args::flag(args, "include_patterns", true) {
        out.push_str(&format_matches(
            &PatternDetector::new().analyze_source(&relative, &content),
        ));
        let refactoring = RefactoringDetector::new();
        out.push('\n');
        out.push_str(&refactoring.generate_report(&refactoring.analyze_file(&content)));
    }
    ToolResult::text(out)
}

/// Weighted keywords of the concepts a query names ("auth" -> login, token).
fn concept_terms(concepts: &[&str]) -> Vec<WeightedTerm> {
    let semantic = SemanticSearch::new();
    concepts
        .iter()
        .take(2)
        .flat_map(|concept| semantic.get_keywords(concept))
        .map(|keyword| WeightedTerm {
            text: keyword.to_string(),
            weight: 0.35,
        })
        .collect()
}

pub(crate) fn semantic_search(runtime: &Runtime, args: &Args) -> ToolResult {
    if let Err(e) = args::require(args, &["query"]) {
        return ToolResult::error(e);
    }
    let index = match runtime.fresh_index() {
        Ok(index) => index,
        Err(e) => return ToolResult::error(e),
    };
    if index.node_count() == 0 {
        return super::navigation::empty_index(index);
    }
    let query = args::string(args, "query", "");
    let scope = args::string(args, "file_path", args::string(args, "scope", ""));
    if !scope.is_empty() {
        if let Err(e) = runtime.resolve_path(scope, true) {
            return ToolResult::error(format!("Invalid file path: {e}"));
        }
    }
    let (query, shown, note) = limited_query(query);
    let concepts = SemanticSearch::new().search_by_concept(&query);
    let results = index.search(&SearchOptions {
        query: query.to_string(),
        scope: scope.to_string(),
        limit: args::bounded(args, "limit", 10, 1, 50),
        extra_terms: concept_terms(&concepts),
        ..SearchOptions::default()
    });
    let mut title = format!(
        "{note}Concept-expanded lexical search for {}",
        quote(&shown)
    );
    if !concepts.is_empty() {
        let shown = &concepts[..concepts.len().min(2)];
        let _ = write!(title, " (lexicon concepts: {})", shown.join(", "));
    }
    ToolResult::text(if results.is_empty() {
        format!("{title}:\n\nNo matching files. Try other words or search_codebase for exact identifiers.")
    } else {
        format_results(&title, &results)
    })
}

pub(crate) fn get_code_summary(runtime: &Runtime, args: &Args) -> ToolResult {
    let (absolute, relative, content) = match target_file(runtime, args) {
        Ok(file) => file,
        Err(reply) => return reply,
    };
    let file = indexed(runtime, &absolute);
    let (imports, exports) = metadata(file.as_ref());
    let summarizer = Summarizer::new();
    let summary = summarizer.summarize_file(&relative, &content, imports, exports);
    let mut out = summarizer.generate_quick_summary(&summary);
    if let Some(file) = file.as_ref().filter(|f| !f.symbols.is_empty()) {
        out.push_str("\nTop-level symbols:\n");
        for symbol in file.symbols.iter().take(40) {
            let location = line_range(symbol);
            let _ = if symbol.signature.is_empty() {
                writeln!(
                    out,
                    "  - {} {} ({location})",
                    symbol.kind,
                    symbol.qualified_name()
                )
            } else {
                writeln!(out, "  - {} ({location})", symbol.signature)
            };
        }
        if file.symbols.len() > 40 {
            let _ = writeln!(out, "  ... {} more", file.symbols.len() - 40);
        }
    }
    ToolResult::text(out)
}

pub(crate) fn detect_patterns(runtime: &Runtime, args: &Args) -> ToolResult {
    let (_, relative, content) = match target_file(runtime, args) {
        Ok(file) => file,
        Err(reply) => return reply,
    };
    let category = args::string(args, "category", "all");
    if !["all", "security", "quality", "style", "maintainability"].contains(&category) {
        return ToolResult::error(
            "category must be one of: all, security, quality, style, maintainability",
        );
    }
    let mut matches = PatternDetector::new().analyze_source(&relative, &content);
    if category != "all" {
        matches.retain(|m| m.category == category);
    }
    ToolResult::text(if matches.is_empty() {
        format!("No patterns detected in {relative}")
    } else {
        format!(
            "Pattern detection for {relative}:\n\n{}",
            format_matches(&matches)
        )
    })
}
