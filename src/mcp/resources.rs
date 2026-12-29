//! The five live resources.

use super::handlers::lifecycle::brief_text;
use super::json::Json;
use super::runtime::SyncEvent;
use super::Runtime;
use crate::indexer::RepoMapOptions;
use crate::smartsearch::PatternDetector;

struct Resource {
    uri: &'static str,
    name: &'static str,
    description: &'static str,
    mime: &'static str,
}

/// Sorted by name, the order clients are given.
const RESOURCES: [Resource; 5] = [
    Resource {
        uri: "repoquiver://brief",
        name: "Autonomous Project Brief",
        description: "Startup brief with PageRank architecture skeleton, storage persistence status, recent session notes, and git status.",
        mime: "text/markdown",
    },
    Resource {
        uri: "repoquiver://git-status",
        name: "Live Git Worktree Status",
        description: "JSON snapshot of current branch and uncommitted modified, added, deleted, and untracked files.",
        mime: "application/json",
    },
    Resource {
        uri: "repoquiver://repo-map",
        name: "PageRank Repository Map",
        description: "Token-budgeted architectural skeleton ranked by local import graph centrality.",
        mime: "text/plain",
    },
    Resource {
        uri: "repoquiver://sync-history",
        name: "Post-Edit Sync History",
        description: "JSON log of the sync_after_edit runs of this server process: touched files, findings counts, and durations. Not kept across restarts; runs of the `repoquiver sync` command are not in it.",
        mime: "application/json",
    },
    Resource {
        uri: "repoquiver://audit",
        name: "Repository Health & Audit",
        description: "JSON snapshot: circular local imports, counts of heuristic findings by category in the first 250 files, storage persistence, and largest files by estimated tokens.",
        mime: "application/json",
    },
];

/// The resource URIs in the order they are registered.
pub const URIS: [&str; 5] = [
    "repoquiver://brief",
    "repoquiver://repo-map",
    "repoquiver://audit",
    "repoquiver://sync-history",
    "repoquiver://git-status",
];

/// The `resources/list` entries with their sort names.
pub(super) fn listing() -> Vec<(&'static str, Json)> {
    RESOURCES
        .iter()
        .map(|r| {
            let entry = Json::object([
                ("uri", r.uri.into()),
                ("name", r.name.into()),
                ("description", r.description.into()),
                ("mimeType", r.mime.into()),
            ]);
            (r.name, entry)
        })
        .collect()
}

fn pretty(value: &Json) -> String {
    value.encode_pretty() + "\n"
}

fn audit(runtime: &Runtime) -> Result<String, String> {
    let index = runtime.fresh_index()?;
    let status = index.status();
    let stats = index.stats();
    let cycles = index.find_import_cycles(20);
    let (mut security, mut quality, mut style, mut maintainability) = (0, 0, 0, 0);
    let scanned = index.files(250);
    for file in &scanned {
        for m in PatternDetector::new().analyze_source(&file.path, &file.content) {
            match m.category {
                "security" => security += 1,
                "quality" => quality += 1,
                "maintainability" => maintainability += 1,
                _ => style += 1,
            }
        }
    }
    let heuristic = Json::object([
        ("filesScanned", scanned.len().into()),
        (
            "note",
            "Heuristic pattern counts; does not replace dedicated SAST or test execution.".into(),
        ),
        ("maintainabilityCount", Json::from(maintainability as usize)),
        ("qualityCount", Json::from(quality as usize)),
        ("securityCount", Json::from(security as usize)),
        ("styleCount", Json::from(style as usize)),
    ]);
    let largest = stats
        .largest
        .iter()
        .map(|f| {
            Json::object([
                ("Path", f.path.as_str().into()),
                ("Tokens", f.tokens.into()),
            ])
        })
        .collect();
    Ok(pretty(&Json::object([
        ("estimatedTokens", stats.total_tokens.into()),
        ("heuristicAudit", heuristic),
        (
            "importCycles",
            Json::Array(cycles.iter().map(|c| Json::strings(c)).collect()),
        ),
        ("indexedFiles", stats.files.into()),
        ("largestFiles", Json::Array(largest)),
        ("storagePersistIssue", status.persist_reason.into()),
        ("storagePersistent", status.persistent.into()),
        ("tokenEstimator", "fitted-unit-weights".into()),
        (
            "workspace",
            status.root.to_string_lossy().into_owned().into(),
        ),
    ])))
}

/// A count, or null for one that was not taken.
fn count(value: Option<usize>) -> Json {
    value.map_or(Json::Null, Into::into)
}

fn sync_history(runtime: &Runtime) -> String {
    let event = |e: &SyncEvent| {
        Json::object([
            ("timestamp", e.timestamp.as_str().into()),
            ("summary", e.summary.as_str().into()),
            ("touchedFiles", Json::strings(&e.touched_files)),
            ("findingsCount", count(e.findings_count)),
            ("cycleCount", e.cycle_count.into()),
            ("affectedTests", count(e.affected_tests)),
            ("durationMs", Json::Number(e.duration_ms.to_string())),
        ])
    };
    let events = runtime.recent_syncs(25).iter().map(event).collect();
    pretty(&Json::object([("events", Json::Array(events))]))
}

fn git_status(runtime: &Runtime) -> String {
    let unavailable =
        |reason: String| Json::object([("available", false.into()), ("reason", reason.into())]);
    let payload = match runtime.git() {
        None => unavailable(
            "Workspace is not a git repository or git binary is unavailable".to_string(),
        ),
        Some(git) => match git.get_status() {
            Err(e) => unavailable(format!("{e:#}")),
            Ok(status) => Json::object([
                ("added", Json::strings(&status.added)),
                ("available", true.into()),
                ("branch", status.branch.into()),
                ("deleted", Json::strings(&status.deleted)),
                ("modified", Json::strings(&status.modified)),
                ("untracked", Json::strings(&status.untracked)),
            ]),
        },
    };
    pretty(&payload)
}

/// The MIME type and text of a resource.
pub(super) fn read(runtime: &Runtime, uri: &str) -> Result<(&'static str, String), String> {
    let resource = RESOURCES
        .iter()
        .find(|r| r.uri == uri)
        .ok_or_else(|| format!("unknown resource: {uri}"))?;
    let text = match uri {
        "repoquiver://brief" => {
            let brief = brief_text(runtime, 2800)?;
            runtime.noting_truncation(brief)
        }
        "repoquiver://repo-map" => {
            let options = RepoMapOptions {
                max_tokens: 3500,
                max_files: 40,
                ..RepoMapOptions::default()
            };
            let map = runtime.fresh_index()?.build_repo_map(options).rendered;
            runtime.noting_truncation(map)
        }
        "repoquiver://audit" => audit(runtime)?,
        "repoquiver://sync-history" => sync_history(runtime),
        _ => git_status(runtime),
    };
    Ok((resource.mime, text))
}
