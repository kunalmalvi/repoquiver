//! The post-edit sync and the start-of-session brief.

use crate::smartsearch::PatternDetector;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use rayon::prelude::*;

use super::{describe_removed, sessions, truncate};
use crate::git::LineRange;
use crate::indexer::{
    estimate_tokens, format_duration, parse_version, ImpactOptions, RepoMapOptions,
};
use crate::log_debug;
use crate::mcp::args::{self, Args};
use crate::mcp::runtime::{detect_language, SyncEvent};
use crate::mcp::{Runtime, ToolResult};
use crate::model::FileSnapshot;
use crate::parser::{detect_language as source_language, is_test_path};
use crate::session::SessionFull;
use crate::util::group_paths;

/// The touched files a sync names.
const TOUCHED_LISTED: usize = 20;

/// The summary the post-edit hook passes: a label, not a note about the work.
const HOOK_SUMMARY: &str = "PostToolUse auto-sync";

/// What a sync found in the touched files.
#[derive(Default)]
struct Checks {
    /// Files that are there but could not be checked, and why.
    unread: Vec<String>,
    findings: Vec<String>,
    tests: BTreeSet<String>,
    dependents: BTreeSet<String>,
}

/// The files named in `list`, or else, when none is named, those git says are
/// changed. Also the names left out for lying outside the project.
fn touched_files(runtime: &Runtime, list: &[String]) -> (Vec<String>, Vec<String>) {
    let mut touched = BTreeSet::new();
    let mut outside = Vec::new();
    for part in list {
        match runtime.resolve_path(part, false) {
            Ok((_, relative)) => drop(touched.insert(relative)),
            Err(_) => outside.push(part.clone()),
        }
    }
    if list.is_empty() {
        if let Some(status) = runtime.git().and_then(|git| git.get_status().ok()) {
            touched.extend(status.modified);
            touched.extend(status.added);
            touched.extend(status.untracked);
            touched.extend(status.deleted);
            touched.extend(status.renamed_from);
        }
    }
    (touched.into_iter().collect(), outside)
}

/// Reports what deleting touched files broke: imports that now point at
/// nothing, and code that still names what the files defined.
fn check_deleted(runtime: &Runtime, touched: &[String], checks: &mut Checks) {
    let root = runtime.indexer.root();
    let gone: Vec<&str> = touched
        .iter()
        .map(String::as_str)
        .filter(|path| !source_language(path).is_empty())
        .filter(|path| root.join(path).symlink_metadata().is_err())
        .collect();
    // The last committed text of each, where there is one.
    let mut committed = runtime
        .git()
        .and_then(|git| git.get_files_at("HEAD", &gone).ok())
        .unwrap_or_default();
    committed.resize(gone.len(), None);
    let deleted: Vec<FileSnapshot> = gone
        .into_iter()
        .zip(committed)
        .filter_map(|(path, content)| parse_version(path, &content.unwrap_or_default()))
        .collect();
    let broken_imports = runtime.indexer.broken_imports(&deleted);
    let whole = [LineRange {
        start: 1,
        end: usize::MAX,
    }];
    // Within a package no import breaks, but calls into the file still do.
    // Each file is checked against the whole index, so they are checked side by
    // side: a renamed directory deletes hundreds.
    let removed_by_file: Vec<_> = deleted
        .par_iter()
        .map(|file| {
            let index = &runtime.indexer;
            if index.get_file_info(&file.path).is_some() {
                return (Vec::new(), Vec::new());
            }
            let importers: Vec<&str> = broken_imports
                .iter()
                .filter(|b| b.target == file.path)
                .map(|b| b.importer.as_str())
                .collect();
            let removed = index.removed_symbols(file, None, &whole, &importers);
            (importers, removed)
        })
        .collect();
    for (file, (importers, removed)) in deleted.iter().zip(removed_by_file) {
        for mut removed in removed {
            // An importer is already reported for its import.
            removed
                .uses
                .retain(|(path, _)| !importers.contains(&path.as_str()));
            if removed.uses.is_empty() {
                continue;
            }
            checks.findings.push(format!(
                "[warning/removed-symbol] {} {}",
                file.path,
                describe_removed(&removed)
            ));
            for (path, _) in removed.uses {
                if is_test_path(&path) {
                    checks.tests.insert(path);
                } else {
                    checks.dependents.insert(path);
                }
            }
        }
    }
    for broken in &broken_imports {
        let place = match broken.line {
            0 => broken.importer.clone(),
            line => format!("{}:{line}", broken.importer),
        };
        checks.findings.push(format!(
            "[warning/broken-import] {place} imports {}, which no longer exists",
            broken.target
        ));
        if is_test_path(&broken.importer) {
            checks.tests.insert(broken.importer.clone());
        } else {
            checks.dependents.insert(broken.importer.clone());
        }
    }
}

fn check(runtime: &Runtime, touched: &[String]) -> Checks {
    let mut checks = Checks::default();
    check_deleted(runtime, touched, &mut checks);
    for relative in touched {
        let (absolute, _, content) = match runtime.read_file(relative) {
            Ok(file) => file,
            Err(why) => {
                // A deleted file is what `check_deleted` looks at.
                if runtime.indexer.root().join(relative).exists() {
                    checks.unread.push(format!("{relative} ({why})"));
                }
                continue;
            }
        };
        for m in PatternDetector::new().analyze_source(relative, &content) {
            if m.category == "security" || m.severity == "warning" {
                checks.findings.push(format!(
                    "[{}/{}] {relative}:{} {}: {}",
                    m.severity,
                    m.category,
                    m.line,
                    m.pattern,
                    truncate(&m.content, 120)
                ));
            }
        }
        if let Some(impact) = runtime.indexer.analyze_impact(&ImpactOptions {
            file_path: absolute.to_string_lossy().into_owned(),
            depth: 2,
            ..ImpactOptions::default()
        }) {
            checks.dependents.extend(impact.direct_dependents);
            checks.tests.extend(impact.affected_tests);
        }
    }
    checks
}

/// Records the sync in project history and in the project's latest session.
/// False when the session did not take the note.
fn remember(runtime: &Runtime, summary: &str, note: &str) -> bool {
    let root = runtime.indexer.root();
    let path = root.to_string_lossy();
    if let Some(projects) = &runtime.projects {
        let _ = projects.register_project(&path, detect_language(root), summary);
    }
    let session = runtime
        .sessions
        .list_sessions()
        .into_iter()
        .find(|s| s.project_id == path)
        .or_else(|| runtime.sessions.create_session(&path).ok());
    let Some(session) = session else {
        return false;
    };
    match runtime.sessions.add_message(&session.id, "assistant", note) {
        Ok(()) => true,
        // A full session takes no more notes: carry on in a new one.
        Err(e) if e.is::<SessionFull>() => {
            runtime.sessions.create_session(&path).is_ok_and(|next| {
                runtime
                    .sessions
                    .add_message(&next.id, "assistant", note)
                    .is_ok()
            })
        }
        Err(_) => false,
    }
}

/// Brings the index up to date for a sync. False when there is none to check
/// the touched files against.
fn refresh(runtime: &Runtime, touched: &[String]) -> Result<bool, String> {
    let index = &runtime.indexer;
    if !index.held_elsewhere() {
        index
            .ensure_fresh(Some(Duration::ZERO))
            .map_err(|e| format!("failed to rescan index after edit: {e:#}"))?;
        return Ok(true);
    }
    // The server that holds the index watches the project, and what a command
    // parses is thrown away with it: parsing everything again would only cost
    // time. Its saved index, brought up to date with the edits, is enough.
    if index.node_count() == 0 {
        return Ok(false);
    }
    let paths: Vec<_> = touched.iter().map(|path| index.root().join(path)).collect();
    // The second call is for directories that are gone, with all below them.
    if let Err(e) = index
        .update_files(&paths)
        .and_then(|()| index.prune(&paths))
    {
        log_debug!("failed to read some touched files: {e:#}");
    }
    Ok(true)
}

pub(crate) fn sync_after_edit(runtime: &Runtime, args: &Args) -> ToolResult {
    let started = Instant::now();
    let index = &runtime.indexer;
    let record_memory = args::flag(args, "record_memory", true);
    let run_checks = args::flag(args, "run_checks", true);
    let (touched, outside) = touched_files(runtime, &args::list(args, "files"));
    let indexed = match refresh(runtime, &touched) {
        Ok(indexed) => indexed,
        Err(e) => return ToolResult::error(e),
    };
    if indexed {
        runtime.record_index();
    }

    let checks = if run_checks {
        check(runtime, &touched)
    } else {
        Checks::default()
    };
    let summary = match args::string(args, "summary", "") {
        "" if touched.is_empty() && !outside.is_empty() => {
            "No file in the project was named".to_string()
        }
        "" if touched.is_empty() && indexed => {
            format!(
                "Refreshed the index ({} files); no changed files",
                index.node_count()
            )
        }
        "" if touched.is_empty() => "No modified files".to_string(),
        "" => format!("Updated {}", touched[..touched.len().min(5)].join(", ")),
        given => given.to_string(),
    };
    // Counts that were not looked for are not zero.
    let findings_count = run_checks.then_some(checks.findings.len());
    let tests_count = (run_checks && indexed).then_some(checks.tests.len());
    let recorded = record_memory && {
        let count = |n: Option<usize>| n.map_or_else(|| "unknown".to_string(), |n| n.to_string());
        let note = format!(
            "[sync_after_edit] {summary} | touched={} | issues={} | affected_tests={}",
            touched.len(),
            count(findings_count),
            count(tests_count),
        );
        // A placeholder must not replace the last real note about the work.
        let unnamed = touched.is_empty() && args::string(args, "summary", "").is_empty();
        let work = if unnamed || summary == HOOK_SUMMARY {
            ""
        } else {
            &summary
        };
        remember(runtime, work, &note)
    };

    let cycles = index.find_import_cycles(10);
    let elapsed = started.elapsed();
    runtime.record_sync(SyncEvent {
        timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        summary: summary.clone(),
        touched_files: touched.clone(),
        findings_count,
        cycle_count: cycles.len(),
        affected_tests: tests_count,
        duration_ms: elapsed.as_millis(),
    });

    let mut out = format!(
        "# Post-Edit Auto-Sync Complete ({})\n",
        format_duration(elapsed)
    );
    if !index.held_elsewhere() {
        let _ = writeln!(out, "Index updated: {} files indexed", index.node_count());
        let status = index.status();
        if !status.persistent {
            let _ = writeln!(
                out,
                "Warning: the index is not saved to disk ({})",
                status.persist_reason
            );
        }
    } else if indexed {
        let _ = writeln!(
            out,
            "Index: held by another RepoQuiver process (normally the server, which indexes edits \
             itself); checked against its saved copy and the touched files ({} files)",
            index.node_count()
        );
    } else {
        out.push_str(
            "Index: held by another RepoQuiver process (normally the server, which indexes edits \
             itself); it has saved nothing yet, so imports, dependents and tests were not checked\n",
        );
    }
    let shown = &touched[..touched.len().min(TOUCHED_LISTED)];
    let more = match touched.len() - shown.len() {
        0 => String::new(),
        more => format!(", +{more} more"),
    };
    let _ = writeln!(
        out,
        "Touched files ({}): {}{more}",
        touched.len(),
        shown.join(", ")
    );
    let missing: Vec<&str> = touched
        .iter()
        .filter(|path| index.root().join(path).symlink_metadata().is_err())
        .map(String::as_str)
        .collect();
    for (label, files) in [
        ("Not on disk (deleted, or a wrong path)", missing.join(", ")),
        ("Ignored, outside the project", outside.join(", ")),
        ("Not checked", checks.unread.join(", ")),
    ] {
        if !files.is_empty() {
            let _ = writeln!(out, "{label}: {files}");
        }
    }
    if !run_checks {
        out.push_str(
            "Checks skipped (run_checks=false): findings, dependents and affected tests were not looked for\n",
        );
        if indexed {
            let _ = writeln!(out, "Local import cycles: {}", cycles.len());
        }
    } else {
        let _ = write!(
            out,
            "Heuristic alerts in touched files: {}",
            checks.findings.len()
        );
        if indexed {
            let _ = writeln!(
                out,
                " | Local import cycles: {}\nImpacted dependents: {} | Affected test files: {}",
                cycles.len(),
                checks.dependents.len(),
                checks.tests.len()
            );
        } else {
            out.push('\n');
        }
    }
    if !checks.findings.is_empty() {
        out.push_str("\n## Heuristic Findings to Review\n");
        for finding in checks.findings.iter().take(15) {
            let _ = writeln!(out, "- {finding}");
        }
    } else if run_checks && touched.len() > missing.len() + checks.unread.len() {
        out.push_str(
            "\nNo issues detected by enabled RepoQuiver heuristic rules on touched files.\n",
        );
    } else if run_checks && touched.is_empty() && !outside.is_empty() {
        out.push_str("\nNo file in the project was named, so there was nothing to check.\n");
    } else if run_checks {
        out.push_str("\nThere was no file content to check.\n");
    }
    if !cycles.is_empty() {
        out.push_str("\n## Circular Local Imports Detected\n");
        for cycle in cycles.iter().take(5) {
            let _ = writeln!(out, "- {}", cycle.join(" -> "));
        }
    }
    if !checks.tests.is_empty() {
        out.push_str("\n## Recommended Tests to Run\n");
        let shown: Vec<&str> = checks.tests.iter().take(10).map(String::as_str).collect();
        for test in group_paths(shown) {
            let _ = writeln!(out, "- {test}");
        }
    }
    if record_memory && !recorded {
        let _ = writeln!(out, "\nSession memory could NOT be updated: {summary}");
    } else if record_memory {
        // A summary made up from the touched files would only repeat them.
        let noted = match args::string(args, "summary", "") {
            "" => String::new(),
            given => format!(": {given}"),
        };
        match runtime.sessions.persist_reason() {
            None => {
                let _ = writeln!(out, "\nSession memory updated{noted}");
            }
            Some(reason) => {
                let _ = writeln!(
                    out,
                    "\nSession memory is NOT saved to disk ({reason}){noted}"
                );
            }
        }
    }
    ToolResult::text(out)
}

pub(crate) fn brief_text(runtime: &Runtime, max_tokens: usize) -> Result<String, String> {
    let index = runtime.fresh_index()?;
    let status = index.status();
    let storage = if status.persistent {
        "persistent (disk)".to_string()
    } else {
        format!("DEGRADED memory-only ({})", status.persist_reason)
    };
    let root = index.root();
    let name = root.file_name().map_or_else(
        || root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut out = format!("# RepoQuiver Brief — {name}\n");
    let _ = writeln!(out, "Workspace: {}", root.display());
    let _ = writeln!(
        out,
        "Indexed files: {} | Auto-Watch: {} | Storage: {storage}",
        index.node_count(),
        runtime.watching()
    );
    if let Some(reason) = runtime.sessions.persist_reason() {
        let _ = writeln!(out, "Sessions: NOT saved, kept in memory only ({reason})");
    }
    let recorded = runtime
        .projects
        .as_ref()
        .and_then(|p| p.get_project(&root.to_string_lossy()));
    if let Some(project) = recorded.filter(|p| !p.last_work.is_empty()) {
        let _ = writeln!(out, "Last recorded work: {}", project.last_work);
    }
    if let Some(status) = runtime.git().and_then(|git| git.get_status().ok()) {
        let dirty = status.modified.len()
            + status.added.len()
            + status.deleted.len()
            + status.untracked.len();
        let _ = writeln!(
            out,
            "Git branch: {} ({dirty} uncommitted changes)",
            status.branch
        );
    }
    let notes = sessions::recent_notes(runtime);
    let next = "\n## Recommended Post-Edit Step\nCall sync_after_edit(files, summary) after editing files to incrementally refresh the graph, run heuristic checks, list affected tests, and record session memory.\n";
    let spent = estimate_tokens(&out) + estimate_tokens(&notes) + estimate_tokens(next);
    let map = index.build_repo_map(RepoMapOptions {
        max_tokens: max_tokens.saturating_sub(spent).max(200),
        max_files: 20,
        ..RepoMapOptions::default()
    });
    if map.total_files > 0 {
        out.push_str("\n## Top Architectural Modules\n");
        // The map's own title repeats this heading and the file count above.
        let titled = map.rendered.starts_with("# Repository Map");
        let body = map
            .rendered
            .split_once("\n\n")
            .filter(|_| titled)
            .map_or(&*map.rendered, |(_, body)| body);
        out.push_str(body);
    }
    out.push_str(&notes);
    out.push_str(next);
    Ok(out)
}

pub(crate) fn get_harness_brief(runtime: &Runtime, args: &Args) -> ToolResult {
    let max_tokens = args::bounded(args, "max_tokens", 2500, 500, 12000);
    match brief_text(runtime, max_tokens) {
        Ok(text) => ToolResult::text(text),
        Err(e) => ToolResult::error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn syncs_are_still_recorded_once_the_session_is_full() {
        let project = tempfile::tempdir().unwrap();
        let history = tempfile::tempdir().unwrap();
        let mut runtime = Runtime::new(&Config {
            project_path: project.path().to_path_buf(),
            history_dir: Some(history.path().to_path_buf()),
            watch: false,
            ..Config::default()
        })
        .unwrap();
        runtime.sessions.set_limit(2048);
        let path = runtime.indexer.root().to_string_lossy().into_owned();
        // Each note fits an empty session, and two do not.
        for i in 0..3 {
            remember(&runtime, "work", &format!("note {i} {}", "x".repeat(1200)));
        }
        let sessions = runtime.sessions.list_sessions_by_project(&path);
        assert_eq!(sessions.len(), 3);
        assert!(sessions.iter().all(|s| s.messages.len() == 1));
    }
}
