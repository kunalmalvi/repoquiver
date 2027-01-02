//! `review_changes`: what a diff touches, who depends on it, and what looks
//! wrong in it.

use crate::smartsearch::RefactoringDetector;
use crate::smartsearch::{PatternDetector, PatternMatch};
use std::collections::{BTreeSet, HashSet};
use std::fmt::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::declaration::declaration;
use super::navigation::label;
use super::{describe_removed, git_unavailable, truncate};
use crate::cancel::Cancel;
use crate::git::{FileDiffHunks, GitAnalyzer};
use crate::indexer::{
    innermost_names, language_family, parse_version, symbols_touching_lines, BrokenImport, Indexer,
    ReferenceOptions, ReferenceResult, RemovedSymbol,
};
use crate::mcp::args::{self, Args};
use crate::mcp::{Runtime, ToolResult};
use crate::model::{FileSnapshot, Symbol};
use crate::parser::{detect_language, is_test_path};
use crate::util::group_paths;
use rayon::prelude::*;

/// How long language servers have, all together, to report callers.
const REFERENCE_DEADLINE: Duration = Duration::from_secs(30);
/// The changed symbols listed, and checked for callers, in each file.
const SYMBOLS_PER_FILE: usize = 12;
/// The lookups given to language servers at once: all of their matches are
/// held until the servers answer.
const LOOKUPS_AT_ONCE: usize = 32;
/// The length past which the symbols of further files are left out, so that
/// what follows them, which matters most, is not cut off.
const DETAILS_UP_TO: usize = 60_000;
/// The longest signature shown.
const SIGNATURE_SHOWN: usize = 160;

/// One file of the diff as the index sees it.
struct Changed<'a> {
    hunk: &'a FileDiffHunks,
    /// Absent for a deleted or unindexed file.
    file: Option<Arc<FileSnapshot>>,
    /// The old version, where the change removed lines or the file.
    before: Option<FileSnapshot>,
}

impl Changed<'_> {
    /// The symbols with added or changed lines, and those lines were removed
    /// from.
    fn touched(&self) -> Vec<&Symbol> {
        let Some(file) = self.file.as_deref() else {
            return Vec::new();
        };
        let changed = symbols_touching_lines(file, &self.hunk.ranges);
        let shrunk: HashSet<String> = self.before.as_ref().map_or_else(HashSet::new, |before| {
            symbols_touching_lines(before, &self.hunk.removed)
                .into_iter()
                .map(Symbol::qualified_name)
                .collect()
        });
        file.symbols
            .iter()
            .filter(|&symbol| {
                changed.iter().any(|&c| std::ptr::eq(c, symbol))
                    || shrunk.contains(&symbol.qualified_name())
            })
            .collect()
    }

    /// The definitions the change took away, and who still names them.
    fn removed(&self, index: &Indexer, broken: &[BrokenImport]) -> Vec<RemovedSymbol> {
        let Some(before) = &self.before else {
            return Vec::new();
        };
        // Judged by the files on disk, which must show the change too.
        let now = self.file.as_deref();
        let present = match self.hunk.status.as_str() {
            "deleted" => index.get_file_info(&before.path).is_none(),
            _ => now.is_some(),
        };
        if !present {
            return Vec::new();
        }
        let importers: Vec<&str> = broken.iter().map(|b| b.importer.as_str()).collect();
        index.removed_symbols(before, now, &self.hunk.removed, &importers)
    }

    /// Whether a finding on `line` is about changed code.
    fn is_changed_line(&self, line: usize) -> bool {
        self.hunk.status == "added"
            // Nothing to go by, as for a pure rename.
            || self.hunk.additions + self.hunk.deletions == 0
            || self
                .hunk
                .ranges
                .iter()
                .any(|r| line + 2 >= r.start && line <= r.end + 2)
    }
}

/// A file as `commit` has it, when the index would take it.
fn version_at(
    index: &Indexer,
    git: &GitAnalyzer,
    commit: &str,
    path: &str,
) -> Option<Arc<FileSnapshot>> {
    // On disk but not indexed: ignored, vendored, or otherwise left out.
    if index.get_file_info(path).is_none() && index.root().join(path).exists() {
        return None;
    }
    let content = git.get_file_at(commit, path).ok()?;
    parse_version(path, &content).map(Arc::new)
}

/// The old version of each file the change removed lines from, moved or
/// deleted, in the order of `hunks`.
fn old_versions(
    git: &GitAnalyzer,
    base: &str,
    hunks: &[FileDiffHunks],
) -> Vec<Option<FileSnapshot>> {
    let wanted: Vec<usize> = (0..hunks.len())
        .filter(|&at| {
            let hunk = &hunks[at];
            let unchanged =
                hunk.removed.is_empty() && !matches!(&*hunk.status, "deleted" | "renamed");
            hunk.status != "added" && !unchanged && !detect_language(&hunk.old_path).is_empty()
        })
        .collect();
    let paths: Vec<&str> = wanted.iter().map(|&at| &*hunks[at].old_path).collect();
    let contents = git.get_files_at(base, &paths).unwrap_or_default();
    let parsed: Vec<(usize, Option<FileSnapshot>)> = wanted
        .into_par_iter()
        .zip(contents)
        .map(|(at, content)| {
            let version = content.and_then(|c| parse_version(&hunks[at].old_path, &c));
            (at, version)
        })
        .collect();
    let mut versions: Vec<Option<FileSnapshot>> = hunks.iter().map(|_| None).collect();
    for (at, version) in parsed {
        versions[at] = version;
    }
    versions
}

/// Callers of the listed exported symbols, in listing order. Language servers
/// are asked in batches that share a deadline.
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
    let cancel = Cancel::current();
    if type_aware {
        requests
            .chunks(LOOKUPS_AT_ONCE)
            .flat_map(|some| index.find_references_batch(some))
            .collect()
    } else {
        // Each reads every file that names the symbol, so they run side by
        // side; only the listed matches of each are kept.
        index.in_pool(|| {
            requests
                .par_iter()
                .flat_map_iter(|r| index.references(std::slice::from_ref(r), &cancel))
                .collect()
        })
    }
}

/// The items shown of each kind in the note on one edit.
const EDIT_ITEMS: usize = 5;

/// What the uncommitted edit of one file means for the rest of the project,
/// kept short enough to follow every edit: definitions removed while still in
/// use, changed signatures with callers elsewhere, and findings on the changed
/// lines. Empty when there is nothing to act on, or no git to compare with.
/// The index must already hold the edit.
pub(crate) fn edit_notes(runtime: &Runtime, path: &str) -> String {
    let index = &runtime.indexer;
    let Some((git, base, hunk)) = runtime.git().and_then(|git| {
        let (base, hunk) = git.get_file_change(path).ok()??;
        Some((git, base, hunk))
    }) else {
        return String::new();
    };
    let before = old_versions(git, &base, std::slice::from_ref(&hunk))
        .pop()
        .flatten();
    let change = Changed {
        hunk: &hunk,
        file: index.get_file_info(&hunk.path),
        before,
    };
    let mut lines = Vec::new();
    let mut tests: BTreeSet<String> = BTreeSet::new();
    let removed = change.removed(index, &[]);
    for symbol in removed
        .iter()
        .filter(|r| !r.uses.is_empty())
        .take(EDIT_ITEMS)
    {
        lines.push(describe_removed(symbol));
        let users = symbol.uses.iter().map(|(user, _)| user);
        tests.extend(users.filter(|user| is_test_path(user)).cloned());
    }
    // Callers matter when the declaration changed, not on every edit of a body,
    // of a value, or of the layout.
    let language = detect_language(path);
    let redeclared = change.touched().into_iter().filter(|symbol| {
        symbol.exported
            && change.before.as_ref().is_some_and(|before| {
                let name = symbol.qualified_name();
                let now = declaration(symbol, language);
                let mut old = before.symbols.iter().filter(|s| s.qualified_name() == name);
                old.clone().next().is_some() && old.all(|s| declaration(s, language) != now)
            })
    });
    for symbol in redeclared.take(EDIT_ITEMS) {
        let found = index.find_references(&ReferenceOptions {
            symbol: symbol.qualified_name(),
            file_path: path.to_string(),
            include_tests: true,
            limit: 30,
            ..ReferenceOptions::default()
        });
        // Matched by name, so a file of another language can turn up. Schemas
        // are the exception: the code generated from them is used elsewhere.
        let schema = matches!(language, "proto" | "graphql" | "sql");
        let user = |file: &str| {
            file != path
                && (schema || language_family(detect_language(file)) == language_family(language))
        };
        let users = found.uses.iter().filter(|f| user(&f.path));
        let total: usize = users.clone().map(|f| f.references + f.tests).sum();
        if total == 0 {
            continue;
        }
        tests.extend(
            users
                .filter(|f| f.tests > 0 && is_test_path(&f.path))
                .map(|f| f.path.clone()),
        );
        let places: Vec<String> = found
            .references
            .iter()
            .chain(&found.test_refs)
            .filter(|r| user(&r.file_path))
            .take(EDIT_ITEMS)
            .map(|r| format!("{}:{}", r.file_path, r.line))
            .collect();
        let more = match total.saturating_sub(places.len()) {
            0 => String::new(),
            more => format!(" +{more} more"),
        };
        let signature = label(symbol);
        lines.push(format!(
            "signature changed: {} (used in {}{more})",
            truncate(&signature, SIGNATURE_SHOWN),
            places.join(", ")
        ));
    }
    if let Some(file) = &change.file {
        let found = PatternDetector::new().analyze_problems(&file.path, &file.content);
        let found = found.iter().filter(|m| change.is_changed_line(m.line));
        for m in found.take(EDIT_ITEMS) {
            lines.push(format!(
                "{path}:{} {}: {}",
                m.line,
                m.pattern,
                truncate(&m.content, 120)
            ));
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let changed_symbols = innermost_names(&change.touched());
    let to_run = index.tests_to_run(&[(path.to_string(), changed_symbols)]);
    tests.extend(to_run.reached);
    let by_import = tests.is_empty();
    if by_import {
        tests.extend(to_run.by_import);
    }
    let mut note = format!("RepoQuiver, after your edit of {path}:\n");
    for line in lines {
        let _ = writeln!(note, "- {line}");
    }
    // A package marker among the tests holds none.
    tests.retain(|test| !test.ends_with("__init__.py"));
    if !tests.is_empty() {
        let shown: Vec<&str> = tests.iter().take(EDIT_ITEMS).map(String::as_str).collect();
        let more = match tests.len() - shown.len() {
            0 => String::new(),
            more => format!(" +{more} more"),
        };
        let how = if by_import {
            " (by import or name; no call found)"
        } else {
            ""
        };
        let _ = writeln!(note, "Tests to run{how}: {}{more}", shown.join(", "));
    }
    note
}

pub(crate) fn review_changes(runtime: &Runtime, args: &Args) -> ToolResult {
    review(runtime, args).unwrap_or_else(|reply| reply)
}

fn review(runtime: &Runtime, args: &Args) -> Result<ToolResult, ToolResult> {
    let git = runtime.git().ok_or_else(|| git_unavailable(runtime))?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let from = args::string(args, "from", "");
    let to = args::string(args, "to", "");
    let include_analysis = args::flag(args, "include_analysis", true);

    let changes = git
        .get_changes(from, to)
        .map_err(|e| ToolResult::error(format!("Failed to inspect changes: {e:#}")))?;
    let hunks = &changes.files;
    if hunks.is_empty() {
        return Ok(ToolResult::text(
            "No diff changes found for the requested range.",
        ));
    }
    let added: usize = hunks.iter().map(|h| h.additions).sum();
    let deleted: usize = hunks.iter().map(|h| h.deletions).sum();
    let target = changes.target.as_deref();
    let range = match (from, to) {
        (given, "") if given.contains("..") => given.to_string(),
        _ => match target {
            None if from.is_empty() => "working tree vs HEAD".to_string(),
            None => format!("{from}..working tree"),
            Some(_) if from.is_empty() => format!("{to}^..{to}"),
            Some(_) => format!("{from}..{to}"),
        },
    };
    let changed: Vec<Changed> = hunks
        .iter()
        .zip(old_versions(git, &changes.base, hunks))
        .map(|(hunk, before)| Changed {
            hunk,
            file: match target {
                _ if hunk.status == "deleted" => None,
                Some(commit) => version_at(index, git, commit, &hunk.path),
                None => index.get_file_info(&hunk.path),
            },
            before,
        })
        .collect();
    let gone: Vec<FileSnapshot> = changed
        .iter()
        .filter(|c| matches!(&*c.hunk.status, "deleted" | "renamed"))
        .filter_map(|c| c.before.clone())
        .collect();
    let broken = index.broken_imports(&gone);
    let changed_paths: HashSet<&str> = hunks.iter().map(|h| h.path.as_str()).collect();
    let references = callers(index, &changed, runtime.servers.is_some());

    let mut header = format!("# Change Review ({range})\n\n");
    if target.is_some() {
        // As the caller named it: `to`, or the right side of `a..b`.
        let right = from.rsplit_once("..").map(|(_, right)| right);
        let named = [Some(to), right]
            .into_iter()
            .flatten()
            .map(|name| name.trim_matches('.').trim())
            .find(|name| !name.is_empty())
            .unwrap_or("HEAD");
        let _ = writeln!(
            header,
            "Symbols and findings are read from {named}; callers, dependents and tests are those of the working tree."
        );
    }
    let _ = writeln!(
        header,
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
            // That a name is shared matters to someone asking about it, not
            // once for every symbol a change touches.
            if result.shared_note.as_ref() != Some(note) && !notes.contains(&note.as_str()) {
                notes.push(note);
            }
        }
    }
    if !engines.is_empty() {
        let _ = writeln!(header, "Type-aware results from {}.", engines.join(", "));
    }
    for note in notes
        .into_iter()
        .chain(changes.notes.iter().map(String::as_str))
    {
        let _ = writeln!(header, "Note: {note}");
    }
    let mut references = references.iter();
    let mut affected_tests: BTreeSet<String> = BTreeSet::new();
    let mut dependents: BTreeSet<String> = BTreeSet::new();
    let mut findings = Vec::new();
    let mut breakage = Vec::new();
    let mut out = String::from("\n## Modified Files & Symbols\n");
    let mut shortened = false;
    let lost_by_change: Vec<Vec<BrokenImport>> = changed
        .iter()
        .map(|change| {
            broken
                .iter()
                .filter(|b| b.target == change.hunk.old_path)
                .cloned()
                .collect()
        })
        .collect();
    // Each looks through the whole index or file, so they run side by side.
    let cancel = Cancel::current();
    let examined: Vec<(Vec<RemovedSymbol>, Vec<PatternMatch>)> = index.in_pool(|| {
        changed
            .par_iter()
            .zip(&lost_by_change)
            .map(|(change, lost)| {
                if cancel.requested() {
                    return Default::default();
                }
                let found = change.file.as_ref().filter(|_| include_analysis);
                let found = found.map_or_else(Vec::new, |file| {
                    let mut found =
                        PatternDetector::new().analyze_problems(&file.path, &file.content);
                    found.retain(|m| change.is_changed_line(m.line));
                    found
                });
                (change.removed(index, lost), found)
            })
            .collect()
    });
    for ((change, lost), (mut removed, found)) in changed.iter().zip(&lost_by_change).zip(examined)
    {
        if cancel.requested() {
            break;
        }
        let hunk = change.hunk;
        let _ = writeln!(
            out,
            "\n- {} [{}, +{}/-{}]",
            hunk.path, hunk.status, hunk.additions, hunk.deletions
        );
        let detailed = out.len() < DETAILS_UP_TO;
        if !detailed && !shortened {
            shortened = true;
            out.push_str(
                "  (symbols of this and later files are left out; review a narrower range, or use get_diff with file_path)\n",
            );
        }
        let listed_up_to = out.len();
        let touched = change.touched();
        if !touched.is_empty() {
            let language = detect_language(&hunk.path);
            let schema = matches!(language, "proto" | "graphql" | "sql");
            let compatible = |path: &str| {
                schema || language_family(detect_language(path)) == language_family(language)
            };
            out.push_str("  Modified symbols:\n");
            for symbol in touched.iter().take(SYMBOLS_PER_FILE) {
                let label = label(symbol);
                let label = truncate(&label, SIGNATURE_SHOWN);
                let name = symbol.qualified_name();
                let sig_changed = change.before.as_ref().is_some_and(|before| {
                    let now = declaration(symbol, language);
                    let mut old = before.symbols.iter().filter(|s| s.qualified_name() == name);
                    old.clone().next().is_some() && old.all(|s| declaration(s, language) != now)
                });
                let unexported = !symbol.exported
                    && change.before.as_ref().is_some_and(|before| {
                        before
                            .symbols
                            .iter()
                            .any(|s| s.qualified_name() == name && s.exported)
                    });
                let tag = if unexported {
                    " [no longer exported]"
                } else if sig_changed && symbol.exported {
                    " [signature changed]"
                } else {
                    ""
                };
                let _ = writeln!(out, "    * {label} (L{}){tag}", symbol.location.line);
                if unexported {
                    let found = index.find_references(&ReferenceOptions {
                        symbol: name.clone(),
                        file_path: hunk.path.clone(),
                        include_tests: true,
                        limit: 15,
                        ..ReferenceOptions::default()
                    });
                    let external: usize = found
                        .uses
                        .iter()
                        .filter(|f| !changed_paths.contains(f.path.as_str()) && compatible(&f.path))
                        .map(|f| f.references)
                        .sum();
                    if external > 0 {
                        let _ = writeln!(
                            out,
                            "      external callers of now-private symbol: {external} reference(s) outside changed files"
                        );
                        breakage.push(format!(
                            "[warning/unexported-symbol] {}:{} `{name}` is no longer exported ({external} external reference(s))",
                            hunk.path, symbol.location.line
                        ));
                    }
                    affected_tests.extend(
                        found
                            .uses
                            .iter()
                            .filter(|f| {
                                compatible(&f.path)
                                    && (f.tests > 0 || f.unconfirmed > 0 && is_test_path(&f.path))
                            })
                            .map(|f| f.path.clone()),
                    );
                    continue;
                }
                if !symbol.exported {
                    continue;
                }
                let Some(refs) = references.next() else {
                    continue;
                };
                let outside = || {
                    let uses = refs.uses.iter();
                    uses.filter(|f| !changed_paths.contains(f.path.as_str()) && compatible(&f.path))
                };
                let external: usize = outside().map(|f| f.references).sum();
                if external > 0 {
                    let _ = writeln!(
                        out,
                        "      external callers: {external} reference(s) outside changed files"
                    );
                    if sig_changed {
                        breakage.push(format!(
                            "[warning/signature-changed] {}:{} `{name}` signature changed ({external} external reference(s))",
                            hunk.path, symbol.location.line
                        ));
                    }
                }
                // A server may not see every caller (a package that does not
                // compile, say), so those matched by name are not dropped.
                let by_name: usize = outside().map(|f| f.unconfirmed).sum();
                if by_name > 0 {
                    let _ = writeln!(
                        out,
                        "      matched by name only: {by_name} reference(s) outside changed files"
                    );
                }
                affected_tests.extend(
                    refs.uses
                        .iter()
                        .filter(|f| {
                            compatible(&f.path)
                                && (f.tests > 0 || f.unconfirmed > 0 && is_test_path(&f.path))
                        })
                        .map(|f| f.path.clone()),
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

        // Those still in use first, so that the limit does not hide them.
        removed.sort_by_key(|r| r.uses.is_empty());
        if !removed.is_empty() {
            out.push_str("  Removed symbols:\n");
            for symbol in removed.iter().take(SYMBOLS_PER_FILE) {
                let text = describe_removed(symbol);
                let _ = writeln!(out, "    * {text}");
                if !symbol.uses.is_empty() {
                    breakage.push(format!("[warning/removed-symbol] {} {text}", hunk.path));
                }
            }
            if removed.len() > SYMBOLS_PER_FILE {
                let _ = writeln!(
                    out,
                    "    ... +{} more symbols",
                    removed.len() - SYMBOLS_PER_FILE
                );
            }
        }
        if !lost.is_empty() {
            out.push_str("  Broken imports:\n");
            for import in lost {
                let place = match import.line {
                    0 => import.importer.clone(),
                    line => format!("{}:{line}", import.importer),
                };
                let _ = writeln!(out, "    * {place} still imports {}", import.target);
                breakage.push(format!(
                    "[warning/broken-import] {place} imports {}, which no longer exists",
                    import.target
                ));
            }
        }
        if !detailed {
            out.truncate(listed_up_to);
        }
        let users = removed
            .iter()
            .flat_map(|r| r.uses.iter().map(|(path, _)| path))
            .chain(lost.iter().map(|b| &b.importer));
        for user in users.filter(|u| !changed_paths.contains(u.as_str())) {
            if is_test_path(user) {
                affected_tests.insert(user.clone());
            } else {
                dependents.insert(user.clone());
            }
        }

        let Some(file) = &change.file else {
            continue;
        };
        // Blast radius of this changed file.
        dependents.extend(
            index
                .get_related(&file.path, 1, "dependents")
                .into_iter()
                .map(|d| d.file_path)
                .filter(|d| !is_test_path(d) && !changed_paths.contains(d.as_str())),
        );

        for m in found {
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
        for r in RefactoringDetector::new().warnings(file) {
            if change.is_changed_line(r.line) {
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
        for dependent in group_paths(dependents.iter().take(25).map(String::as_str)) {
            let _ = writeln!(out, "  - {dependent}");
        }
        if dependents.len() > 25 {
            let _ = writeln!(out, "  ... +{} more", dependents.len() - 25);
        }
    }
    let symbols: Vec<(String, Vec<String>)> = changed
        .iter()
        .filter_map(|change| {
            let path = change.file.as_ref()?.path.clone();
            Some((path, innermost_names(&change.touched())))
        })
        .collect();
    let mut to_run = index.tests_to_run(&symbols);
    affected_tests.append(&mut to_run.reached);
    to_run
        .by_import
        .retain(|test| !affected_tests.contains(test));
    let total = affected_tests.len() + to_run.by_import.len();
    if total > 0 {
        let _ = writeln!(out, "\n## Recommended Tests To Run ({total})");
        for (title, tests) in [
            ("", &affected_tests),
            (
                "  By import or name; no call into the change found:\n",
                &to_run.by_import,
            ),
        ] {
            if !tests.is_empty() {
                out.push_str(title);
            }
            for test in group_paths(tests.iter().map(String::as_str)) {
                let _ = writeln!(out, "  - {test}");
            }
        }
    }
    // For working-tree reviews, detect local import cycles touching changed files.
    let mut cycle_alerts = 0usize;
    if target.is_none() {
        for cycle in index.find_import_cycles(25) {
            if cycle.iter().any(|p| changed_paths.contains(p.as_str())) {
                cycle_alerts += 1;
                breakage.push(format!(
                    "[warning/import-cycle] circular local import involving changed file(s): {}",
                    cycle.join(" -> ")
                ));
            }
        }
    }
    let breaking_other = breakage.len().saturating_sub(cycle_alerts);
    let heuristic_count = findings.len();
    let has_security = findings
        .iter()
        .any(|f| f.starts_with("[error/") || f.contains("/security]"));
    let risk = if !breakage.is_empty() || has_security {
        "HIGH"
    } else if heuristic_count > 0 || dependents.len() >= 5 {
        "MEDIUM"
    } else {
        "LOW"
    };
    let mut summary_parts = Vec::new();
    if breaking_other > 0 {
        summary_parts.push(format!(
            "{breaking_other} breaking {}",
            if breaking_other == 1 {
                "change"
            } else {
                "changes"
            }
        ));
    }
    if cycle_alerts > 0 {
        summary_parts.push(format!(
            "{cycle_alerts} import {}",
            if cycle_alerts == 1 { "cycle" } else { "cycles" }
        ));
    }
    if include_analysis && heuristic_count > 0 {
        summary_parts.push(format!(
            "{heuristic_count} heuristic {}",
            if heuristic_count == 1 {
                "finding"
            } else {
                "findings"
            }
        ));
    }
    if !dependents.is_empty() {
        summary_parts.push(format!(
            "{} downstream {}",
            dependents.len(),
            if dependents.len() == 1 {
                "dependent"
            } else {
                "dependents"
            }
        ));
    }
    if total > 0 {
        summary_parts.push(format!(
            "{total} {} to run",
            if total == 1 { "test" } else { "tests" }
        ));
    }
    if summary_parts.is_empty() {
        let _ = writeln!(
            header,
            "Risk summary: {risk} — no breaking changes or heuristic warnings detected on changed lines"
        );
    } else {
        let _ = writeln!(
            header,
            "Risk summary: {risk} — {}",
            summary_parts.join(", ")
        );
    }

    if include_analysis {
        // What the change breaks comes before what merely looks wrong.
        findings.splice(0..0, breakage);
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
    header.push_str(&out);
    Ok(ToolResult::text(header))
}
