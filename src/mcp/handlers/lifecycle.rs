//! The post-edit sync and the start-of-session brief.

use crate::smartsearch::PatternDetector;
use std::collections::BTreeSet;
use std::fmt::Write;
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};

use super::truncate;
use crate::indexer::{format_duration, ImpactOptions, RepoMapOptions};
use crate::mcp::args::{self, Args};
use crate::mcp::runtime::{detect_language, SyncEvent};
use crate::mcp::{Runtime, ToolResult};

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
        if let Some(status) = runtime.git.as_ref().and_then(|git| git.get_status().ok()) {
            touched.extend(status.modified);
            touched.extend(status.added);
            touched.extend(status.untracked);
        }
    }
    touched.into_iter().collect()
}

fn check(runtime: &Runtime, touched: &[String]) -> Checks {
    let mut checks = Checks::default();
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
    if let Some(session) = session {
        let _ = runtime.sessions.add_message(&session.id, "assistant", note);
    }
}

pub(crate) fn sync_after_edit(runtime: &Runtime, args: &Args) -> ToolResult {
    let started = Instant::now();
    let index = &runtime.indexer;
    if let Err(e) = index.ensure_fresh(Some(Duration::ZERO)) {
        return ToolResult::error(format!("failed to rescan index after edit: {e:#}"));
    }
    runtime.record_index();

    let record_memory = args::flag(args, "record_memory", true);
    let run_checks = args::flag(args, "run_checks", true);
    let touched = touched_files(runtime, args::string(args, "files", ""));
    let checks = if run_checks {
        check(runtime, &touched)
    } else {
        Checks::default()
    };
    let summary = match args::string(args, "summary", "") {
        "" if touched.is_empty() => {
            format!("Verified index ({} files up to date)", index.node_count())
        }
        "" => format!("Updated {}", touched[..touched.len().min(5)].join(", ")),
        given => given.to_string(),
    };
    if record_memory {
        let note = format!(
            "[sync_after_edit] {summary} | touched={} | issues={} | affected_tests={}",
            touched.len(),
            checks.findings.len(),
            checks.tests.len()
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
    let _ = writeln!(out, "Index updated: {} files indexed", index.node_count());
    let _ = writeln!(
        out,
        "Touched files ({}): {}",
        touched.len(),
        touched.join(", ")
    );
    let _ = writeln!(
        out,
        "Heuristic alerts in touched files: {} | Local import cycles: {}",
        checks.findings.len(),
        cycles.len()
    );
    let _ = writeln!(
        out,
        "Impacted dependents: {} | Affected test files: {}",
        checks.dependents.len(),
        checks.tests.len()
    );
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
        for test in checks.tests.iter().take(10) {
            let _ = writeln!(out, "- {test}");
        }
    }
    if record_memory {
        let _ = writeln!(out, "\nAutonomous memory updated: {summary}");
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
    let recorded = runtime
        .projects
        .as_ref()
        .and_then(|p| p.get_project(&root.to_string_lossy()));
    if let Some(project) = recorded.filter(|p| !p.last_work.is_empty()) {
        let _ = writeln!(out, "Last recorded work: {}", project.last_work);
    }
    if let Some(status) = runtime.git.as_ref().and_then(|git| git.get_status().ok()) {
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
        out.push_str(&map.rendered);
    }
    out.push_str("\n## Recommended Post-Edit Step\nCall sync_after_edit(files, summary) after editing files to incrementally refresh the graph, run heuristic checks, list affected tests, and record session memory.\n");
    Ok(out)
}

pub(crate) fn get_harness_brief(runtime: &Runtime, args: &Args) -> ToolResult {
    let max_tokens = args::bounded(args, "max_tokens", 2500, 500, 12000);
    match brief_text(runtime, max_tokens) {
        Ok(text) => ToolResult::text(text),
        Err(e) => ToolResult::error(e),
    }
}
