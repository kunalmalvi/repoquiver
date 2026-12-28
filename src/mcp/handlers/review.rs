//! `review_changes`: what a diff touches, who depends on it, and what looks
//! wrong in it.

use crate::smartsearch::PatternDetector;
use crate::smartsearch::RefactoringDetector;
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::navigation::label;
use super::{git_unavailable, truncate};
use crate::git::FileDiffHunks;
use crate::indexer::{
    symbols_touching_lines, ImpactOptions, Indexer, ReferenceOptions, ReferenceResult,
};
use crate::mcp::args::{self, Args};
use crate::mcp::{Runtime, ToolResult};
use crate::model::{FileSnapshot, Symbol};

/// How long language servers have, all together, to report callers.
const REFERENCE_DEADLINE: Duration = Duration::from_secs(30);
/// The changed symbols listed, and checked for callers, in each file.
const SYMBOLS_PER_FILE: usize = 12;

/// One file of the diff as the index sees it.
struct Changed<'a> {
    hunk: &'a FileDiffHunks,
    /// Absent for a deleted or unindexed file.
    file: Option<Arc<FileSnapshot>>,
}

impl Changed<'_> {
    fn touched(&self) -> Vec<&Symbol> {
        self.file.as_deref().map_or_else(Vec::new, |file| {
            symbols_touching_lines(file, &self.hunk.ranges)
        })
    }

    /// Whether a finding on `line` is about changed code.
    fn is_changed_line(&self, line: usize) -> bool {
        self.hunk.status == "added"
            || self.hunk.ranges.is_empty()
            || self
                .hunk
                .ranges
                .iter()
                .any(|r| line + 2 >= r.start && line <= r.end + 2)
    }
}

/// Callers of every listed exported symbol, in listing order. Language servers
/// are asked in one batch so that they share a deadline.
fn callers(index: &Indexer, changed: &[Changed], type_aware: bool) -> Vec<ReferenceResult> {
    let deadline = Some(Instant::now() + REFERENCE_DEADLINE);
    let requests: Vec<ReferenceOptions> = changed
        .iter()
        .flat_map(|change| {
            let path = change.file.as_ref().map(|f| f.path.clone());
            change
                .touched()
                .into_iter()
                .take(SYMBOLS_PER_FILE)
                .filter(|symbol| symbol.exported)
                .map(move |symbol| ReferenceOptions {
                    symbol: symbol.qualified_name(),
                    file_path: path.clone().unwrap_or_default(),
                    include_tests: true,
                    limit: 15,
                    deadline,
                    ..ReferenceOptions::default()
                })
        })
        .collect();
    if type_aware {
        index.find_references_batch(&requests)
    } else {
        // One at a time, so that only one symbol's matches are held at once.
        requests.iter().map(|r| index.find_references(r)).collect()
    }
}

pub(crate) fn review_changes(runtime: &Runtime, args: &Args) -> ToolResult {
    review(runtime, args).unwrap_or_else(|reply| reply)
}

fn review(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let git = runtime
        .git
        .as_ref()
        .ok_or_else(|| git_unavailable(runtime))?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let from = args::string(args, "from", "");
    let to = args::string(args, "to", "");
    let include_analysis = args::flag(args, "include_analysis", true);

    let hunks = git
        .get_changed_hunks(from, to)
        .map_err(|e| ToolResult::error(format!("Failed to inspect changes: {e:#}")))?;
    if hunks.is_empty() {
        return Ok(ToolResult::text(
            "No diff changes found for the requested range.",
        ));
    }
    let added: usize = hunks.iter().map(|h| h.additions).sum();
    let deleted: usize = hunks.iter().map(|h| h.deletions).sum();
    let range = if from.is_empty() && to.is_empty() {
        "working tree vs HEAD".to_string()
    } else {
        format!("{from}..{to}")
    };
    let changed: Vec<Changed> = hunks
        .iter()
        .map(|hunk| Changed {
            hunk,
            file: (hunk.status != "deleted")
                .then(|| index.get_file_info(&hunk.path))
                .flatten(),
        })
        .collect();
    let changed_paths: HashSet<&str> = hunks.iter().map(|h| h.path.as_str()).collect();
    let references = callers(index, &changed, runtime.servers.is_some());

    let mut out = format!("# Change Review ({range})\n\n");
    let _ = writeln!(
        out,
        "Changed files: {} (+{added} / -{deleted} lines)",
        hunks.len()
    );
    let mut engines: Vec<&str> = Vec::new();
    let mut notes: Vec<&str> = Vec::new();
    for result in &references {
        for engine in &result.engines {
            if !engines.contains(&engine.as_str()) {
                engines.push(engine);
            }
        }
        for note in &result.notes {
            if !notes.contains(&note.as_str()) {
                notes.push(note);
            }
        }
    }
    if !engines.is_empty() {
        let _ = writeln!(out, "Type-aware results from {}.", engines.join(", "));
    }
    for note in notes {
        let _ = writeln!(out, "Note: {note}");
    }

    let mut references = references.iter();
    let mut affected_tests: BTreeSet<String> = BTreeSet::new();
    let mut dependents: BTreeSet<String> = BTreeSet::new();
    let mut findings = Vec::new();
    out.push_str("\n## Modified Files & Symbols\n");
    for change in &changed {
        let hunk = change.hunk;
        let _ = writeln!(
            out,
            "\n- {} [{}, +{}/-{}]",
            hunk.path, hunk.status, hunk.additions, hunk.deletions
        );
        let Some(file) = &change.file else {
            continue;
        };

        let touched = change.touched();
        if !touched.is_empty() {
            out.push_str("  Modified symbols:\n");
            for symbol in touched.iter().take(SYMBOLS_PER_FILE) {
                let _ = writeln!(out, "    * {} (L{})", label(symbol), symbol.location.line);
                if !symbol.exported {
                    continue;
                }
                let Some(refs) = references.next() else {
                    continue;
                };
                let external = refs
                    .references
                    .iter()
                    .filter(|r| !changed_paths.contains(r.file_path.as_str()))
                    .count();
                if external > 0 {
                    let _ = writeln!(
                        out,
                        "      external callers: {external} reference(s) outside changed files"
                    );
                }
                // A server may not see every caller (a package that does not
                // compile, say), so those matched by name are not dropped.
                let by_name = refs
                    .unconfirmed
                    .iter()
                    .filter(|r| !changed_paths.contains(r.file_path.as_str()))
                    .count();
                if by_name > 0 {
                    let _ = writeln!(
                        out,
                        "      matched by name only: {by_name} reference(s) outside changed files"
                    );
                }
                let tests = refs.unconfirmed.iter().filter(|r| r.is_test);
                affected_tests.extend(
                    refs.test_refs
                        .iter()
                        .chain(tests)
                        .map(|r| r.file_path.clone()),
                );
            }
            if touched.len() > SYMBOLS_PER_FILE {
                let _ = writeln!(
                    out,
                    "    ... +{} more symbols",
                    touched.len() - SYMBOLS_PER_FILE
                );
            }
        }

        // Blast radius of this changed file.
        if let Some(impact) = index.analyze_impact(&ImpactOptions {
            file_path: file.path.clone(),
            depth: 2,
            ..ImpactOptions::default()
        }) {
            dependents.extend(
                impact
                    .direct_dependents
                    .into_iter()
                    .filter(|d| !changed_paths.contains(d.as_str())),
            );
            affected_tests.extend(impact.affected_tests);
        }

        if !include_analysis {
            continue;
        }
        for m in PatternDetector::new().analyze_source(&file.path, &file.content) {
            if (m.category == "security" || m.severity == "warning")
                && change.is_changed_line(m.line)
            {
                findings.push(format!(
                    "[{}/{}] {}:{} {}: {}",
                    m.severity,
                    m.category,
                    hunk.path,
                    m.line,
                    m.pattern,
                    truncate(&m.content, 120)
                ));
            }
        }
        for r in RefactoringDetector::new().analyze_file(&file.content) {
            if r.severity == "warning" && change.is_changed_line(r.line) {
                findings.push(format!(
                    "[warning/{}] {}:{} {}: {}",
                    r.kind, hunk.path, r.line, r.title, r.description
                ));
            }
        }
    }

    if !dependents.is_empty() {
        let _ = writeln!(
            out,
            "\n## Downstream Dependents Not In This Diff ({})",
            dependents.len()
        );
        for dependent in dependents.iter().take(25) {
            let _ = writeln!(out, "  - {dependent}");
        }
        if dependents.len() > 25 {
            let _ = writeln!(out, "  ... +{} more", dependents.len() - 25);
        }
    }
    if !affected_tests.is_empty() {
        let _ = writeln!(
            out,
            "\n## Recommended Tests To Run ({})",
            affected_tests.len()
        );
        for test in &affected_tests {
            let _ = writeln!(out, "  - {test}");
        }
    }
    if include_analysis {
        out.push_str("\n## Static Analysis Findings on Changed Code\n");
        if findings.is_empty() {
            out.push_str("  No security or warning-level issues detected on modified lines.\n");
        }
        for finding in findings.iter().take(40) {
            let _ = writeln!(out, "  - {finding}");
        }
        if findings.len() > 40 {
            let _ = writeln!(out, "  ... +{} more findings", findings.len() - 40);
        }
    }
    Ok(ToolResult::text(out))
}
