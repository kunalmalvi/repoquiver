//! Token tools and static analysis of files.

use crate::smartsearch::PatternDetector;
use crate::smartsearch::RefactoringDetector;
use crate::smartsearch::SemanticSearch;
use crate::smartsearch::Summarizer;
use crate::token::CodeCompressor;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::fmt::Write;

use chrono::SecondsFormat;

use super::navigation::{format_results, line_range};
use super::{limited_query, truncate};
use crate::indexer::{parse_version, SearchOptions, WeightedTerm};
use crate::mcp::args::{self, Args};
use crate::mcp::{Runtime, ToolResult};
use crate::model::{FileSnapshot, Symbol};
use crate::smartsearch::{function_complexity, PatternMatch};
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
    let compressed = compressor.compress(text, level);
    let optimized = compressor.truncate_to_tokens(&compressed, max_tokens);
    let before = compressor.estimate_tokens(text);
    let kept = compressor.estimate_tokens(&compressed);
    let after = compressor.estimate_tokens(&optimized);
    // What was cut off is lost, not saved, so it is reported apart.
    let savings = if before > 0 {
        (before as f64 - kept as f64) / before as f64 * 100.0
    } else {
        0.0
    };
    let (note, cut) = if optimized.len() < compressed.len() {
        let lost = kept.saturating_sub(after);
        (
            " (truncated to fit the budget)",
            format!(
                "\nCut off: the last ~{lost} tokens of the text did not fit and are missing below"
            ),
        )
    } else {
        ("", String::new())
    };
    // Not capped: the budget bounds it.
    ToolResult {
        text: format!("Original: ~{before} tokens\nOptimized: ~{after} tokens{note}\nBudget: {max_tokens} tokens\nSavings from removing comments and blank lines: {savings:.1}%{cut}\n\n{optimized}"),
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
        let languages: Vec<String> = stats
            .languages
            .iter()
            .map(|(language, files)| {
                let tokens = stats.language_tokens.get(language).copied().unwrap_or(0);
                let noun = if *files == 1 { "file" } else { "files" };
                format!("{language} {files} {noun} (~{tokens} tokens)")
            })
            .collect();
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

/// The imports and exports of a parsed file.
fn metadata(file: Option<&FileSnapshot>) -> (&[String], &[String]) {
    file.map_or((&[], &[]), |f| (&f.imports, &f.exports))
}

/// The most complex functions of a parsed file, or "" when it has none.
fn complexity_report(file: &FileSnapshot) -> String {
    const SHOWN: usize = 10;
    let mut functions = function_complexity(file);
    if functions.is_empty() {
        return String::new();
    }
    functions.sort_by_key(|f| (Reverse(f.complexity), f.start_line));
    let mut out = String::from(
        "Cyclomatic complexity per function (estimate from branch keywords and boolean operators; ternaries not counted):\n",
    );
    for function in functions.iter().take(SHOWN) {
        let name = file
            .symbols
            .iter()
            .find(|s| {
                s.location.line == function.start_line
                    && s.location.end_line.max(s.location.line) == function.end_line
            })
            .map(Symbol::qualified_name)
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  - {name} (L{}-{}): {}",
            function.start_line, function.end_line, function.complexity
        );
    }
    if functions.len() > SHOWN {
        let _ = writeln!(out, "  ... {} more, none higher", functions.len() - SHOWN);
    }
    out.push('\n');
    out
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
    let (_, relative, content) = match target_file(runtime, args) {
        Ok(file) => file,
        Err(reply) => return reply,
    };
    // Parsed from the text just read: the index may be older.
    let file = parse_version(&relative, content.as_bytes());
    let (imports, exports) = metadata(file.as_ref());
    let mut out = format!("Analysis for: {relative}\n\n");
    if args::flag(args, "include_summary", true) {
        let summarizer = Summarizer::new();
        let summary = summarizer.summarize_file(&relative, &content, imports, exports);
        out.push_str(&summarizer.generate_quick_summary(&summary));
        out.push('\n');
        if let Some(file) = &file {
            out.push_str(&complexity_report(file));
        }
    }
    if args::flag(args, "include_patterns", true) {
        out.push_str(&format_matches(
            &PatternDetector::new().analyze_source(&relative, &content),
        ));
        let refactoring = RefactoringDetector::new();
        out.push('\n');
        let hints = match &file {
            Some(file) => refactoring.analyze_snapshot(file),
            None => refactoring.analyze_file(&content),
        };
        out.push_str(&refactoring.generate_report(&hints));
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
    let (_, relative, content) = match target_file(runtime, args) {
        Ok(file) => file,
        Err(reply) => return reply,
    };
    let file = parse_version(&relative, content.as_bytes());
    let (imports, exports) = metadata(file.as_ref());
    let summarizer = Summarizer::new();
    let summary = summarizer.summarize_file(&relative, &content, imports, exports);
    let mut out = summarizer.generate_quick_summary(&summary);
    if let Some(file) = file.as_ref().filter(|f| !f.symbols.is_empty()) {
        out.push_str("\nSymbols:\n");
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
