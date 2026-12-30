//! Project intelligence and symbol navigation tools.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;

use super::{limited_query, notes, short_hash, truncate};
use crate::contextpack;
use crate::indexer::{
    format_duration, ImpactOptions, Indexer, ReferenceHit, ReferenceOptions, RepoMapOptions,
    SearchOptions, SearchResult, SymbolSearchOptions, MAX_FILES, MAX_FILE_SIZE,
    MAX_SYMBOL_QUERY_BYTES,
};
use crate::mcp::args::{self, Args};
use crate::mcp::{cap_output, Runtime, ToolResult};
use crate::model::Symbol;
use crate::parser::detect_language as source_language;
use crate::util::{group_paths, quote, take_bytes};

/// The partly parsed files that `index_project` names.
const MAX_PARTLY_PARSED_SHOWN: usize = 10;

/// What tools say about a project with nothing to index.
pub(super) fn empty_index(index: &Indexer) -> ToolResult {
    ToolResult::text(format!("The index for {} has no supported source files (Go, JS/TS, Vue, Svelte, Python, Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL).", index.root().display()))
}

/// The most files suggested for a path that names none.
const MAX_PATHS_SUGGESTED: usize = 3;

/// The reply about a file that is not in the index, saying why, or which file
/// was probably meant.
fn not_indexed(index: &Indexer, path: &str) -> ToolResult {
    let mut message = format!("File not found in index: {path}");
    let Ok(relative) = index.resolve_path(path) else {
        return ToolResult::error(message);
    };
    match std::fs::metadata(index.root().join(&relative)) {
        Ok(found) if found.is_dir() => {
            let _ = write!(
                message,
                "\nIt is a directory: pass a file, or list its files with get_project_graph(scope={}).",
                quote(&relative)
            );
        }
        Ok(_) if source_language(&relative).is_empty() => {
            message.push_str("\nIt exists, but only source files are indexed.");
        }
        // The note about the file limit, added to every reply, says why.
        Ok(_) if !index.truncation_note().is_empty() => {}
        Ok(_) => {
            let _ = write!(
                message,
                "\nIt exists, but is left out: ignored by git, in a hidden or dependency directory, a link, binary, minified, or over {} KiB.",
                MAX_FILE_SIZE >> 10
            );
        }
        Err(_) => {
            let name = relative.rsplit('/').next().unwrap_or(&relative);
            let ending = format!("/{relative}");
            let files = index.files(0);
            let mut similar: Vec<&str> = files
                .iter()
                .map(|file| file.path.as_str())
                .filter(|path| path.ends_with(&ending))
                .collect();
            if similar.is_empty() {
                similar.extend(
                    files
                        .iter()
                        .map(|file| file.path.as_str())
                        .filter(|path| path.rsplit('/').next() == Some(name)),
                );
            }
            if !similar.is_empty() {
                let shown = &similar[..similar.len().min(MAX_PATHS_SUGGESTED)];
                let _ = write!(message, "\nDid you mean: {}?", shown.join(", "));
            }
        }
    }
    ToolResult::error(message)
}

/// The optional `scope` argument, checked to lie inside the project.
fn scope<'a>(runtime: &Runtime, args: &'a Args) -> Result<&'a str, ToolResult> {
    let scope = args::string(args, "scope", "");
    if !scope.is_empty() {
        runtime
            .resolve_path(scope, true)
            .map_err(|e| ToolResult::error(format!("Invalid scope: {e}")))?;
    }
    Ok(scope)
}

/// The refreshed index, or what to reply when there is nothing to search.
fn searchable(runtime: &Runtime) -> Result<&Indexer, ToolResult> {
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    if index.node_count() == 0 {
        return Err(empty_index(index));
    }
    Ok(index)
}

pub(crate) fn get_repo_map(runtime: &Runtime, args: &Args) -> ToolResult {
    repo_map(runtime, args).unwrap_or_else(|reply| reply)
}

fn repo_map(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let index = searchable(runtime)?;
    let scope = scope(runtime, args)?;
    let max_tokens = args::bounded(args, "max_tokens", 3000, 300, 30000);
    let max_files = args::bounded(args, "max_files", 40, 1, 150);
    let focus = args::list(args, "focus_files");
    let note = notes::unused_focus(index, &focus, scope);
    let focus_files = focus
        .iter()
        .filter_map(|part| runtime.resolve_path(part, false).ok())
        .map(|(_, relative)| relative)
        .collect();
    let map = index.build_repo_map(RepoMapOptions {
        scope: scope.to_string(),
        max_tokens,
        max_files,
        focus_files,
    });
    Ok(if map.total_files == 0 {
        ToolResult::text("No indexed files match the requested scope.")
    } else {
        ToolResult::text(note + &map.rendered)
    })
}

/// `L3` or `L3-9`.
pub(super) fn line_range(symbol: &Symbol) -> String {
    let location = &symbol.location;
    if location.end_line > location.line {
        format!("L{}-{}", location.line, location.end_line)
    } else {
        format!("L{}", location.line)
    }
}

/// The signature, or the kind and name when there is none.
pub(super) fn label(symbol: &Symbol) -> String {
    if symbol.signature.is_empty() {
        format!("{} {}", symbol.kind, symbol.qualified_name())
    } else {
        symbol.signature.clone()
    }
}

pub(crate) fn find_symbol(runtime: &Runtime, args: &Args) -> ToolResult {
    symbols(runtime, args).unwrap_or_else(|reply| reply)
}

fn symbols(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["query"]).map_err(ToolResult::error)?;
    let index = searchable(runtime)?;
    let scope = scope(runtime, args)?;
    let whole = args::string(args, "query", "");
    let query = take_bytes(whole, MAX_SYMBOL_QUERY_BYTES);
    let note = if query.len() < whole.len() {
        format!("Note: the query is longer than any symbol name; only its first {MAX_SYMBOL_QUERY_BYTES} bytes were searched for.\n")
    } else {
        String::new()
    };
    let include_body = args::flag(args, "include_body", false);
    let matches = index.find_symbols(&SymbolSearchOptions {
        query: query.to_string(),
        kind: args::string(args, "kind", "").to_string(),
        scope: scope.to_string(),
        language: args::string(args, "language", "").to_string(),
        exported_only: args::flag(args, "exported_only", false),
        include_body,
        limit: args::bounded(args, "limit", 20, 1, 100),
    });
    if matches.is_empty() {
        return Ok(ToolResult::text(format!("{note}No symbol definitions found for {}. Try a shorter query, remove kind/language filters, or use search_codebase.", quote(query))));
    }

    let mut out = format!(
        "{note}Found {} symbol definition(s) for {}:\n",
        matches.len(),
        quote(query)
    );
    for (number, found) in matches.iter().enumerate() {
        let symbol = &found.symbol;
        let visibility = if symbol.exported { " [exported]" } else { "" };
        let _ = writeln!(
            out,
            "\n{}. {} ({}){visibility} — {}:{}",
            number + 1,
            symbol.qualified_name(),
            symbol.kind,
            found.file_path,
            line_range(symbol)
        );
        if !symbol.signature.is_empty() {
            let _ = writeln!(out, "   {}", symbol.signature);
        }
        if !symbol.doc.is_empty() {
            let _ = writeln!(out, "   // {}", truncate(&symbol.doc, 180));
        }
        if include_body && !found.body.is_empty() {
            let _ = writeln!(out, "```{}\n{}\n```", found.language, found.body);
            if found.truncated {
                out.push_str("   [body truncated at 120 lines]\n");
            }
        }
    }
    Ok(ToolResult::text(out))
}

/// Lists hits, naming a file once when several are in a row there:
/// `  - file:line [..]: text`, or `  - file` followed by `      line [..]: text`.
fn write_hits(out: &mut String, hits: &[ReferenceHit], write: fn(&mut String, &ReferenceHit)) {
    for in_file in hits.chunk_by(|a, b| a.file_path == b.file_path) {
        if let [hit] = in_file {
            let _ = write!(out, "  - {}:", hit.file_path);
            write(out, hit);
            continue;
        }
        let _ = writeln!(out, "  - {}", in_file[0].file_path);
        for hit in in_file {
            out.push_str("      ");
            write(out, hit);
        }
    }
}

/// `line [kind in caller -> target, as alias, matched by name only, not
/// reported by the language server]: text`
fn write_usage(out: &mut String, hit: &ReferenceHit) {
    let mut caller = String::new();
    if !hit.enclosing_symbol.is_empty() {
        caller = format!(" in {}", hit.enclosing_symbol);
    }
    if !hit.target.is_empty() {
        let _ = write!(caller, " -> {}", hit.target);
    }
    if !hit.alias.is_empty() {
        let _ = write!(caller, ", as {}", hit.alias);
    }
    if hit.by_name {
        caller.push_str(", matched by name only");
    }
    if hit.unreported {
        caller.push_str(", not reported by the language server");
    }
    let _ = writeln!(out, "{} [{}{caller}]: {}", hit.line, hit.kind, hit.text);
}

/// `line [kind]: text`
fn write_unconfirmed(out: &mut String, hit: &ReferenceHit) {
    let _ = writeln!(out, "{} [{}]: {}", hit.line, hit.kind, hit.text);
}

pub(crate) fn find_references(runtime: &Runtime, args: &Args) -> ToolResult {
    references(runtime, args).unwrap_or_else(|reply| reply)
}

fn references(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["symbol"]).map_err(ToolResult::error)?;
    let index = searchable(runtime)?;
    let scope = scope(runtime, args)?;
    let file_path = args::string(args, "file_path", "");
    if !file_path.is_empty() {
        runtime
            .resolve_path(file_path, false)
            .map_err(|e| ToolResult::error(format!("Invalid file_path: {e}")))?;
    }
    let symbol = args::string(args, "symbol", "");
    let mut result = index.find_references(&ReferenceOptions {
        symbol: symbol.to_string(),
        file_path: file_path.to_string(),
        scope: scope.to_string(),
        include_tests: args::flag(args, "include_tests", true),
        limit: args::bounded(args, "limit", 60, 1, 300),
        ..ReferenceOptions::default()
    });
    let note = notes::reference_file(index, file_path, &scope, symbol, &result);
    result.notes.extend(note);
    if result.total_hits == 0 && result.unconfirmed_total == 0 {
        let mut lines = vec![format!("No references found for {}.", quote(symbol))];
        lines.extend(result.notes);
        return Ok(ToolResult::text(lines.join("\n")));
    }

    let mut out = format!(
        "References for {} ({} total hits across {} files):\n",
        quote(symbol),
        result.total_hits,
        result.total_files
    );
    if !result.engines.is_empty() {
        let _ = writeln!(
            out,
            "Type-aware results from {}.",
            result.engines.join(", ")
        );
    }
    for note in &result.notes {
        let _ = writeln!(out, "Note: {note}");
    }
    if result.ruled_out > 0 {
        let _ = writeln!(
            out,
            "Note: not listed: {} other lines where the name means something else (another type's member, a local, a key, another definition); search_codebase shows every match.",
            result.ruled_out
        );
    }
    if !result.definitions.is_empty() {
        let (listed, total) = (result.definitions.len(), result.definitions_total);
        let _ = if listed < total {
            writeln!(
                out,
                "\nDefinitions (showing {listed} of {total}; pass scope or Type.name to narrow):"
            )
        } else {
            writeln!(out, "\nDefinitions ({listed}):")
        };
        write_hits(&mut out, &result.definitions, |out, d| {
            let _ = writeln!(out, "{}: {}", d.line, d.text);
        });
    }
    for (title, hits) in [
        ("Usages", &result.references),
        ("Test usages", &result.test_refs),
    ] {
        if !hits.is_empty() {
            let _ = writeln!(out, "\n{title} ({}):", hits.len());
            write_hits(&mut out, hits, write_usage);
        }
    }
    let unconfirmed = result.unconfirmed_total;
    if result.references.is_empty() && result.test_refs.is_empty() && unconfirmed == 0 {
        out.push_str("\nNo usages found beyond the definition.\n");
    }
    if unconfirmed > 0 {
        let _ = writeln!(
            out,
            "\nMatched by name only, not reported by the language server ({unconfirmed}):"
        );
        write_hits(&mut out, &result.unconfirmed, write_unconfirmed);
        // They stop at the limit: the count says how many there were.
        let shown = result.unconfirmed.len();
        if unconfirmed > shown {
            let _ = writeln!(out, "  ... +{} more", unconfirmed - shown);
        }
    }
    if result.truncated {
        out.push_str("\n[additional references omitted; pass scope or raise limit]\n");
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn analyze_impact(runtime: &Runtime, args: &Args) -> ToolResult {
    impact(runtime, args).unwrap_or_else(|reply| reply)
}

fn impact(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["file_path"]).map_err(ToolResult::error)?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let file_path = args::string(args, "file_path", "");
    runtime
        .resolve_path(file_path, false)
        .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))?;
    let depth = args::bounded(args, "depth", 3, 1, 6);
    let Some(report) = index.analyze_impact(&ImpactOptions {
        file_path: file_path.to_string(),
        symbol: args::string(args, "symbol", "").to_string(),
        depth,
        deadline: None,
    }) else {
        return Err(not_indexed(index, file_path));
    };

    let mut out = String::new();
    let mut target = report.target_file.clone();
    if !report.target_symbol.is_empty() {
        let _ = write!(target, " :: {}", report.target_symbol);
    }
    let _ = writeln!(out, "Impact analysis for {target}");
    let _ = writeln!(out, "Risk level: {}", report.risk_level.to_uppercase());
    out.push_str(&notes::impact_symbol(&report));
    let undefined = report
        .symbol_references
        .as_ref()
        .is_some_and(|refs| refs.definitions.is_empty());
    if undefined {
        let symbol = quote(&report.target_symbol);
        let mut line = if report.symbol_missing {
            format!("Symbol {symbol} was not found: the index has no definition or use of it.")
        } else {
            format!("No definition of {symbol} is indexed; its references are matched by name.")
        };
        if !report.similar_symbols.is_empty() {
            let _ = write!(
                line,
                " Did you mean: {}?",
                report.similar_symbols.join(", ")
            );
        }
        let _ = writeln!(out, "{line}");
    }
    let _ = writeln!(
        out,
        "Direct dependents: {} | Transitive dependents: {} | Affected tests: {}",
        report.direct_dependents.len(),
        report.transitive_dependents.len(),
        report.affected_tests.len()
    );
    if let Some(refs) = &report.symbol_references {
        if !refs.engines.is_empty() {
            let _ = writeln!(
                out,
                "Type-aware references from {}; {} further matches are by name only.",
                refs.engines.join(", "),
                refs.unconfirmed_total
            );
        }
        for note in &refs.notes {
            let _ = writeln!(out, "Note: {note}");
        }
    }
    let note = index.file_dependency_note(&report.target_file);
    if !note.is_empty() {
        let _ = writeln!(out, "{note}");
    }

    let exported = &report.exported_symbols;
    if !exported.is_empty() && report.target_symbol.is_empty() {
        out.push_str("\nExported API surface:\n");
        for symbol in exported.iter().take(15) {
            let _ = writeln!(out, "  - {} (L{})", label(symbol), symbol.location.line);
        }
        if exported.len() > 15 {
            let _ = writeln!(out, "  ... +{} more exported symbols", exported.len() - 15);
        }
    }
    if !report.direct_dependents.is_empty() {
        out.push_str("\nDirect dependents (distance 1):\n");
        for dependent in group_paths(report.direct_dependents.iter().map(String::as_str)) {
            let _ = writeln!(out, "  - {dependent}");
        }
    }
    let transitive = &report.transitive_dependents;
    if !transitive.is_empty() {
        let _ = writeln!(out, "\nTransitive dependents (distance 2..{depth}):");
        let shown: Vec<(usize, &str)> = transitive
            .iter()
            .take(25)
            .map(|d| (d.distance, d.file_path.as_str()))
            .collect();
        write_by_distance(&mut out, &shown, 2);
        if transitive.len() > 25 {
            let _ = writeln!(out, "  ... +{} more", transitive.len() - 25);
        }
    }
    let found = report.symbol_references.as_ref();
    if let Some(refs) = found.filter(|_| !report.symbol_missing) {
        let _ = writeln!(
            out,
            "\nSymbol callers & references for {} ({} non-test, {} test):",
            quote(&report.target_symbol),
            refs.references.len(),
            refs.test_refs.len()
        );
        let shown = refs.references.len().min(25);
        write_hits(&mut out, &refs.references[..shown], write_usage);
        if refs.references.len() > 25 {
            let _ = writeln!(out, "  ... +{} more references", refs.references.len() - 25);
        }
    }
    if !report.affected_tests.is_empty() {
        out.push_str("\nAffected tests to run:\n");
        for test in group_paths(report.affected_tests.iter().map(String::as_str)) {
            let _ = writeln!(out, "  - {test}");
        }
    }

    let mut coupled = runtime
        .git()
        .and_then(|git| git.get_co_changed_files(&report.target_file, 50, 8).ok())
        .unwrap_or_default();
    // One shared commit, such as the first one, is not coupling.
    coupled.retain(|file| file.co_change_count > 1);
    if !coupled.is_empty() {
        out.push_str("\nHistorical co-change coupling (committed together at least twice):\n");
        for file in &coupled {
            let _ = writeln!(
                out,
                "  - {} ({}/{} commits, {:.0}%)",
                file.path,
                file.co_change_count,
                file.total_commits,
                file.coupling_ratio * 100.0
            );
        }
    }
    Ok(ToolResult::text(out))
}

pub(super) fn format_results(title: &str, results: &[SearchResult]) -> String {
    let mut out = format!("{title}:\n");
    for (number, result) in results.iter().enumerate() {
        let _ = write!(out, "\n{}. {}", number + 1, result.file_path);
        if !result.symbol.is_empty() {
            let _ = write!(out, " ({}, line {})", result.best_match, result.line);
        }
        out.push('\n');
        if result.lines.is_empty() {
            let _ = writeln!(out, "   {}", result.best_match);
        }
        for line in &result.lines {
            if line.symbol.is_empty() {
                let _ = writeln!(out, "   {}: {}", line.line, line.text);
            } else {
                let _ = writeln!(out, "   {} [{}]: {}", line.line, line.symbol, line.text);
            }
        }
    }
    out
}

pub(crate) fn search_codebase(runtime: &Runtime, args: &Args) -> ToolResult {
    search(runtime, args).unwrap_or_else(|reply| reply)
}

fn search(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["query"]).map_err(ToolResult::error)?;
    let index = searchable(runtime)?;
    let query = args::string(args, "query", "");
    let scope = scope(runtime, args)?;
    let regex = args::flag(args, "regex", false);
    // A pattern cannot be shortened; its compiled size is limited instead.
    let (_, shown, note) = if regex {
        (query.into(), query.to_string(), String::new())
    } else {
        limited_query(query)
    };
    let options = SearchOptions {
        query: query.to_string(),
        scope: scope.to_string(),
        language: args::string(args, "language", "").to_string(),
        exclude: args::list(args, "exclude").join(","),
        regex,
        limit: args::bounded(args, "limit", 10, 1, 100),
        ..SearchOptions::default()
    };
    let results = if regex {
        index.regex_search(&options).map_err(|e| {
            ToolResult::error(format!(
                "Invalid regular expression {}: {e:#}",
                quote(query)
            ))
        })?
    } else {
        index.search(&options)
    };
    if results.is_empty() {
        return Ok(ToolResult::text(format!("{note}No results for {}. Try fewer or different words, adjust filters, or use semantic_search for concepts.", quote(&shown))));
    }
    let title = format!(
        "{note}{}Found {} results for {}",
        notes::glob_fallback(query, regex, &results),
        results.len(),
        quote(&shown)
    );
    Ok(ToolResult::text(format_results(&title, &results)))
}

pub(crate) fn get_task_context(runtime: &Runtime, args: &Args) -> ToolResult {
    task_context(runtime, args).unwrap_or_else(|reply| reply)
}

fn task_context(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let task = args::string(args, "task", "");
    let anchor = args::string(args, "file_path", "");
    if task.is_empty() && anchor.is_empty() {
        return Err(ToolResult::error(
            "provide a task description, a file_path, or both",
        ));
    }
    let index = searchable(runtime)?;
    if !anchor.is_empty() {
        runtime
            .resolve_path(anchor, false)
            .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))?;
        if index.get_file_info(anchor).is_none() {
            return Err(not_indexed(index, anchor));
        }
    }
    let scope = scope(runtime, args)?;
    // No concept expansion here: a task description already carries enough
    // specific words, and expanding "session" into auth terms adds noise.
    let request = contextpack::Request {
        task: task.to_string(),
        anchor: anchor.to_string(),
        scope: scope.to_string(),
        exclude_tests: args::flag(args, "exclude_tests", false),
        budget: args::bounded(
            args,
            "max_tokens",
            contextpack::DEFAULT_BUDGET,
            500,
            contextpack::MAX_BUDGET,
        ),
        max_files: args::bounded(args, "max_files", contextpack::DEFAULT_MAX_FILES, 1, 50),
        ..contextpack::Request::default()
    };
    let mut context =
        contextpack::build(index, &request).map_err(|e| ToolResult::error(format!("{e:#}")))?;
    if task.is_empty() {
        context.task = anchor.to_string();
    }
    let (_, _, note) = limited_query(task);
    // The budget already bounds the size; only cap pathological cases.
    Ok(ToolResult {
        text: cap_output(
            note + &contextpack::render(&context),
            contextpack::MAX_BUDGET * 5,
            "",
        ),
        is_error: false,
    })
}

pub(crate) fn get_related_files(runtime: &Runtime, args: &Args) -> ToolResult {
    related(runtime, args).unwrap_or_else(|reply| reply)
}

fn related(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["file_path"]).map_err(ToolResult::error)?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let file_path = args::string(args, "file_path", "");
    let depth = args::bounded(args, "depth", 2, 1, 8);
    let direction = args::string(args, "direction", "both");
    if !["both", "dependencies", "dependents"].contains(&direction) {
        return Err(ToolResult::error(
            "direction must be one of: both, dependencies, dependents",
        ));
    }
    runtime
        .resolve_path(file_path, false)
        .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))?;
    if index.get_file_info(file_path).is_none() {
        return Err(not_indexed(index, file_path));
    }
    let related = index.get_related(file_path, depth, direction);
    if related.is_empty() {
        return Ok(ToolResult::text(format!(
            "No local files import or are imported by {file_path} (searched depth {depth})."
        )));
    }
    let mut out = format!("Files related to {file_path} (depth {depth}):\n");
    for (kind, title) in [
        ("dependency", "\nDepends on:\n"),
        ("dependent", "\nUsed by:\n"),
    ] {
        let of_kind: Vec<(usize, &str)> = related
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| (r.distance, r.file_path.as_str()))
            .collect();
        if !of_kind.is_empty() {
            out.push_str(title);
            write_by_distance(&mut out, &of_kind, 1);
        }
    }
    Ok(ToolResult::text(out))
}

/// Lists files that are in order of distance, saying where one further than
/// `nearest` begins.
fn write_by_distance(out: &mut String, files: &[(usize, &str)], nearest: usize) {
    for group in files.chunk_by(|a, b| a.0 == b.0) {
        if group[0].0 > nearest {
            let _ = writeln!(out, "  distance {}:", group[0].0);
        }
        for path in group_paths(group.iter().map(|(_, path)| *path)) {
            let _ = writeln!(out, "  - {path}");
        }
    }
}

pub(crate) fn get_project_graph(runtime: &Runtime, args: &Args) -> ToolResult {
    project_graph(runtime, args).unwrap_or_else(|reply| reply)
}

fn project_graph(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let index = searchable(runtime)?;
    let limit = args::bounded(args, "limit", 100, 1, 2000);
    let scope = args::string(args, "scope", "");
    let mut prefix = String::new();
    if !scope.is_empty() {
        let (_, relative) = runtime
            .resolve_path(scope, true)
            .map_err(|e| ToolResult::error(format!("Invalid scope: {e}")))?;
        if relative != "." {
            prefix = relative;
        }
    }

    let files = index.files(0);
    let mut dependents: HashMap<&str, usize> = HashMap::new();
    for dependency in files.iter().flat_map(|f| &f.resolved_imports) {
        *dependents.entry(dependency).or_default() += 1;
    }
    let (mut shown, mut total) = (0, 0);
    // The files left out, by directory.
    let mut unlisted: BTreeMap<String, usize> = BTreeMap::new();
    let mut listed = String::new();
    for file in &files {
        let inside = prefix.is_empty()
            || file
                .path
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        if !inside {
            continue;
        }
        total += 1;
        if shown >= limit {
            *unlisted.entry(crate::util::dir(&file.path)).or_default() += 1;
            continue;
        }
        shown += 1;
        let _ = writeln!(
            listed,
            "{} {}/{}/{}",
            file.path,
            file.symbols.len(),
            file.resolved_imports.len(),
            dependents.get(file.path.as_str()).copied().unwrap_or(0)
        );
    }
    let mut out = format!(
        "Project graph for {}: {total} files",
        index.root().display()
    );
    if shown < total {
        let _ = write!(out, " (showing {shown}; raise limit or set scope)");
    }
    out.push_str("\n\nFiles (path symbols/local imports/used by):\n");
    out.push_str(&listed);
    if !unlisted.is_empty() {
        out.push_str("\nNot listed, by directory:\n");
        for (directory, count) in &unlisted {
            let _ = writeln!(out, "  {directory}/ {count}");
        }
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn index_project(runtime: &Runtime, args: &Args) -> ToolResult {
    reindex(runtime, args).unwrap_or_else(|reply| reply)
}

fn reindex(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let index = &runtime.indexer;
    let mut target = args::string(args, "path", "");
    let directory;
    if !target.is_empty() {
        let (absolute, relative) = runtime
            .resolve_path(target, true)
            .map_err(|e| ToolResult::error(format!("Invalid path: {e}")))?;
        // A file is rescanned with the rest of its directory.
        if absolute.is_file() {
            directory = crate::util::dir(&relative);
            target = if directory == "." { "" } else { &directory };
        }
    }
    let result = index
        .index(target)
        .map_err(|e| ToolResult::error(format!("Indexing failed: {e:#}")))?;
    runtime.record_index();
    let status = index.status();
    let scope = if target.is_empty() {
        index.root().display().to_string()
    } else {
        target.to_string()
    };
    let mut out = format!(
        "Indexed {scope} in {}\n\n",
        format_duration(result.duration)
    );
    let _ = writeln!(out, "Files in index: {}", status.files);
    let _ = writeln!(
        out,
        "Added: {} | Updated: {} | Removed: {} | Unchanged: {}",
        result.added, result.updated, result.removed, result.unchanged
    );
    if result.skipped > 0 {
        let _ = writeln!(
            out,
            "Skipped: {} (binary, minified, or larger than {} KiB)",
            result.skipped,
            MAX_FILE_SIZE >> 10
        );
    }
    if result.failed > 0 {
        let _ = writeln!(
            out,
            "Unreadable: {} (run with VERBOSE=true for details)",
            result.failed
        );
    }
    if result.truncated && !target.is_empty() {
        let _ = writeln!(out, "Warning: {target} alone has more than {MAX_FILES} source files; only the first {MAX_FILES} are indexed.");
    }
    let note = index.truncation_note();
    if !note.is_empty() {
        let _ = writeln!(out, "{note}");
    }
    let partly = index.partly_parsed();
    if !partly.is_empty() {
        let shown = &partly[..partly.len().min(MAX_PARTLY_PARSED_SHOWN)];
        let more = match partly.len() - shown.len() {
            0 => String::new(),
            more => format!(", +{more} more"),
        };
        let _ = writeln!(
            out,
            "Partly parsed (the parser ran out of time, so symbols may be missing): {}{more}",
            shown.join(", ")
        );
    }
    if !status.persistent {
        let _ = writeln!(
            out,
            "Note: the index is not saved to disk ({}), so it lasts for this session only.",
            status.persist_reason
        );
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn get_file_context(runtime: &Runtime, args: &Args) -> ToolResult {
    file_context(runtime, args).unwrap_or_else(|reply| reply)
}

fn file_context(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    args::require(args, &["file_path"]).map_err(ToolResult::error)?;
    let context_type = args::string(args, "context_type", "all");
    if !["all", "imports", "exports", "dependencies"].contains(&context_type) {
        return Err(ToolResult::error(
            "context_type must be one of: all, imports, exports, dependencies",
        ));
    }
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let file_path = args::string(args, "file_path", "");
    runtime
        .resolve_path(file_path, false)
        .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))?;
    if index.get_file_info(file_path).is_none() {
        return Err(not_indexed(index, file_path));
    }
    let mut out = index.get_file_context(file_path, context_type);
    let history = runtime
        .git()
        .filter(|_| context_type == "all")
        .zip(index.resolve_path(file_path).ok())
        .and_then(|(git, relative)| git.get_file_history(&relative, 3).ok())
        .unwrap_or_default();
    if !history.is_empty() {
        out.push_str("\nRecent commits:\n");
        for commit in &history {
            let _ = writeln!(
                out,
                "  - {} {} ({}, {})",
                short_hash(&commit.hash),
                commit.message,
                commit.author,
                commit.date.format("%Y-%m-%d")
            );
        }
    }
    Ok(ToolResult::text(out))
}
