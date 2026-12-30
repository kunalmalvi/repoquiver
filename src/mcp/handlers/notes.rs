//! What a reply has to own up to: an argument that had no effect, or results
//! that are not what the request suggests.

use crate::indexer::{in_scope, ImpactReport, Indexer, ReferenceResult, SearchResult};

/// The definitions named in a note.
const PLACES_SHOWN: usize = 3;

/// For `focus_files` that cannot be in a map of `scope`.
pub(super) fn unused_focus(index: &Indexer, focus: &[String], scope: &str) -> String {
    let scope = index.resolve_path(scope).unwrap_or_default();
    let scope = if scope == "." { "" } else { &scope };
    let unused: Vec<&str> = focus
        .iter()
        .filter(|path| {
            index
                .get_file_info(path)
                .is_none_or(|file| !in_scope(&file.path, scope))
        })
        .map(String::as_str)
        .collect();
    if unused.is_empty() {
        return String::new();
    }
    format!(
        "Note: ignored focus_files that are not indexed or are outside scope: {}\n\n",
        unused.join(", ")
    )
}

/// For a symbol, or a `file_path`, that the uses listed may not be about.
pub(super) fn reference_file(
    index: &Indexer,
    file_path: &str,
    scope: &str,
    symbol: &str,
    result: &ReferenceResult,
) -> Option<String> {
    let used = result.total_hits > result.definitions_total;
    // Under a scope, the definition may be outside it.
    let undefined = (used && scope.is_empty() && result.definitions.is_empty()).then(|| {
        format!("no definition of {symbol} is indexed; the lines below name it, and may not all use the same thing.")
    });
    if file_path.is_empty() {
        return undefined;
    }
    let Some(file) = index.get_file_info(file_path) else {
        let unindexed = index.resolve_path(file_path).is_ok_and(|rel| {
            !crate::parser::detect_language(&rel).is_empty() && index.root().join(rel).is_file()
        });
        return Some(if unindexed {
            format!("{file_path} is not indexed (vendored, ignored, or too large), so the callers of what it defines cannot be told: the uses below only share the name, and those of indexed definitions are left out.")
        } else {
            format!("file_path {file_path} is not in the index, so it did not affect the results.")
        });
    };
    let elsewhere = !result.definitions.is_empty()
        && result.definitions.iter().all(|d| d.file_path != file.path);
    if !elsewhere {
        return undefined;
    }
    let by_name = result
        .references
        .iter()
        .chain(&result.test_refs)
        .all(|hit| hit.by_name);
    Some(if used && by_name {
        format!(
            "{} does not define {symbol}. It imports nothing that does, so the uses below are matched by name only.",
            file.path
        )
    } else {
        format!("{} does not define {symbol}.", file.path)
    })
}

/// For an impact report whose callers may not be those of the file's symbol.
pub(super) fn impact_symbol(report: &ImpactReport) -> String {
    let (file, symbol) = (&report.target_file, &report.target_symbol);
    let Some(references) = &report.symbol_references else {
        return String::new();
    };
    let definitions = &references.definitions;
    if definitions.is_empty() {
        return String::new();
    }
    if definitions.iter().all(|d| &d.file_path != file) {
        let places: Vec<String> = definitions
            .iter()
            .take(PLACES_SHOWN)
            .map(|d| format!("{}:{}", d.file_path, d.line))
            .collect();
        format!(
            "Warning: {file} does not define {symbol} (defined at {}). The callers below are of that symbol; the dependents are of {file}.\n",
            places.join(", ")
        )
    } else if references.definitions_total > 1 && references.engines.is_empty() {
        format!(
            "Note: {} definitions are named {symbol}; callers are matched by name and may use another of them.\n",
            references.definitions_total
        )
    } else {
        String::new()
    }
}

/// For a glob that matched no path, whose results come from a text search.
pub(super) fn glob_fallback(query: &str, regex: bool, results: &[SearchResult]) -> String {
    // What `Indexer::search` reads as a glob.
    let glob = !regex && query.contains(['*', '?', '[']) && !query.contains([' ', '\t']);
    let unmatched = results.iter().all(|r| r.best_match != "file pattern match");
    if glob && !results.is_empty() && unmatched {
        format!("Note: no file path matches the pattern {query}; these results match it as text.\n")
    } else {
        String::new()
    }
}
