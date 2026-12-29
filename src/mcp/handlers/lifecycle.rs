//! The post-edit sync and the start-of-session brief.

use crate::smartsearch::PatternDetector;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use rayon::prelude::*;

use super::{describe_removed, truncate};
use crate::git::LineRange;
use crate::indexer::{format_duration, parse_version, ImpactOptions, RepoMapOptions};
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

/// What a sync found in the touched files.
#[derive(Default)]
struct Checks {
    findings: Vec<String>,
    tests: BTreeSet<String>,
    dependents: BTreeSet<String>,
}

/// The files named in `list`, or else those git says are changed.
fn touched_files(runtime: &Runtime, list: &str) -> Vec<String> {
    let mut touched: BTreeSet<String> = list
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(|part| runtime.resolve_path(part, false).ok())
        .map(|(_, relative)| relative)
        .collect();
    if touched.is_empty() {
        if let Some(status) = runtime.git().and_then(|git| git.get_status().ok()) {
            touched.extend(status.modified);
            touched.extend(status.added);
            touched.extend(status.untracked);
            touched.extend(status.deleted);
            touched.extend(status.renamed_from);
        }
    }
    touched.into_iter().collect()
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
        let Ok((absolute, _, content)) = runtime.read_file(relative) else {
            continue;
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
fn remember(runtime: &Runtime, summary: &str, note: &str) {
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
        return;
    };
    let added = runtime.sessions.add_message(&session.id, "assistant", note);
    // A full session takes no more notes: carry on in a new one.
    if added.is_err_and(|e| e.is::<SessionFull>()) {
        if let Ok(next) = runtime.sessions.create_session(&path) {
            let _ = runtime.sessions.add_message(&next.id, "assistant", note);
        }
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
    let touched = touched_files(runtime, args::string(args, "files", ""));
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
        "" if touched.is_empty() && indexed => {
            format!("Verified index ({} files up to date)", index.node_count())
        }
        "" if touched.is_empty() => "No modified files".to_string(),
        "" => format!("Updated {}", touched[..touched.len().min(5)].join(", ")),
        given => given.to_string(),
    };
    if record_memory {
        let tests = if indexed {
            checks.tests.len().to_string()
        } else {
            "unknown".to_string()
        };
        let note = format!(
            "[sync_after_edit] {summary} | touched={} | issues={} | affected_tests={tests}",
            touched.len(),
            checks.findings.len(),
        );
        remember(runtime, &summary, &note);
    }

    let cycles = index.find_import_cycles(10);
    let elapsed = started.elapsed();
    runtime.record_sync(SyncEvent {
        timestamp: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        summary: summary.clone(),
        touched_files: touched.clone(),
        findings_count: checks.findings.len(),
        cycle_count: cycles.len(),
        affected_tests: checks.tests.len(),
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
    if !checks.findings.is_empty() {
        out.push_str("\n## Heuristic Findings to Review\n");
        for finding in checks.findings.iter().take(15) {
            let _ = writeln!(out, "- {finding}");
        }
    } else if run_checks {
        out.push_str(
            "\nNo issues detected by enabled RepoQuiver heuristic rules on touched files.\n",
        );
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
    if record_memory {
        // A summary made up from the touched files would only repeat them.
        let noted = match args::string(args, "summary", "") {
            "" => String::new(),
            given => format!(": {given}"),
        };
        match runtime.sessions.persist_reason() {
            None => {
                let _ = writeln!(out, "\nAutonomous memory updated{noted}");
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
    let mut out = format!("# Autonomous RepoQuiver Brief — {name}\n");
    let _ = writeln!(out, "Workspace: {}", root.display());
    let _ = writeln!(
        out,
        "Indexed files: {} | Auto-Watch: {} | Storage: {storage}",
        index.node_count(),
        runtime.config.watch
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
    let map = index.build_repo_map(RepoMapOptions {
        max_tokens: max_tokens.saturating_sub(300).max(600),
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
    out.push_str("\nAfter editing files, call sync_after_edit(files, summary).\n");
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
