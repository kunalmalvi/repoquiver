//! Git tools.

use std::collections::HashSet;
use std::fmt::Write;

use super::{git_unavailable, short_hash, truncate};
use crate::git::{Commit, GitAnalyzer};
use crate::mcp::args::{self, Args};
use crate::mcp::{cap_output, Runtime, ToolResult};
use crate::smartsearch::function_complexity;
use crate::util::quote;

/// Diffs are rarely read in full, so they are capped tighter than other output.
const MAX_DIFF_CHARS: usize = 60000;

type Reply = Result<ToolResult, ToolResult>;

fn analyzer(runtime: &Runtime) -> Result<&GitAnalyzer, ToolResult> {
    runtime.git().ok_or_else(|| git_unavailable(runtime))
}

/// The project-relative form of the path git is to be asked about.
fn relative(runtime: &Runtime, path: &str) -> Result<String, ToolResult> {
    runtime
        .resolve_path(path, false)
        .map(|(_, relative)| relative)
        .map_err(|e| ToolResult::error(format!("Invalid file path: {e}")))
}

fn failed(what: &str) -> impl Fn(anyhow::Error) -> ToolResult + '_ {
    move |e| {
        let why = format!("{e:#}")
            .replace("git command failed: ", "")
            .replace("fatal: ", "");
        ToolResult::error(format!("Failed to {what}: {why}"))
    }
}

fn require(args: &Args, field: &str) -> Result<(), ToolResult> {
    args::require(args, &[field]).map_err(ToolResult::error)
}

/// One line per commit: `hash date time author: message`.
fn format_commits(title: &str, commits: &[Commit]) -> String {
    let mut out = format!("{title}:\n");
    for commit in commits {
        let _ = writeln!(
            out,
            "{} {} {}: {}",
            short_hash(&commit.hash),
            commit.date.format("%Y-%m-%d %H:%M"),
            commit.author,
            commit.message
        );
    }
    out
}

pub(crate) fn get_git_info(runtime: &Runtime, _: &Args) -> ToolResult {
    info(runtime).unwrap_or_else(|reply| reply)
}

fn info(runtime: &Runtime) -> Reply {
    let git = analyzer(runtime)?;
    let info = git.get_repo_info().map_err(failed("get git info"))?;
    let mut out = format!(
        "Git repository: {}\nActive branch: {}\n",
        info.root, info.active_branch
    );
    if !info.remotes.is_empty() {
        let _ = writeln!(out, "Remotes: {}", info.remotes.join(", "));
    }
    if !info.branches.is_empty() {
        out.push_str("\nBranches:\n");
        for branch in info.branches.iter().take(50) {
            let marker = if branch.is_active { "*" } else { " " };
            let _ = writeln!(out, "  {marker} {}", branch.name);
        }
        if info.branches.len() > 50 {
            let _ = writeln!(out, "  ... {} more", info.branches.len() - 50);
        }
    }
    if let Ok(status) = git.get_current_changes() {
        if status.trim().is_empty() {
            out.push_str("\nWorking tree: clean\n");
        } else {
            let lines: Vec<&str> = status.split('\n').collect();
            let _ = writeln!(out, "\nUncommitted changes ({} files):", lines.len());
            for line in lines.iter().take(50) {
                let _ = writeln!(out, "  {line}");
            }
            if lines.len() > 50 {
                let _ = writeln!(out, "  ... {} more", lines.len() - 50);
            }
        }
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn get_commits(runtime: &Runtime, args: &Args) -> ToolResult {
    commits(runtime, args).unwrap_or_else(|reply| reply)
}

fn commits(runtime: &Runtime, args: &Args) -> Reply {
    let git = analyzer(runtime)?;
    let commits = git
        .get_commits(args::bounded(args, "limit", 10, 1, 200))
        .map_err(failed("get commits"))?;
    Ok(ToolResult::text(if commits.is_empty() {
        "No commits yet".to_string()
    } else {
        format_commits(&format!("Recent {} commits", commits.len()), &commits)
    }))
}

pub(crate) fn get_file_history(runtime: &Runtime, args: &Args) -> ToolResult {
    file_history(runtime, args).unwrap_or_else(|reply| reply)
}

fn file_history(runtime: &Runtime, args: &Args) -> Reply {
    require(args, "file_path")?;
    let git = analyzer(runtime)?;
    let path = relative(runtime, args::string(args, "file_path", ""))?;
    let commits = git
        .get_file_history(&path, args::bounded(args, "limit", 10, 1, 200))
        .map_err(failed("get file history"))?;
    Ok(ToolResult::text(if commits.is_empty() {
        if runtime.config().project_path.join(&path).exists() {
            format!("No commits touch {path} (it may be untracked).")
        } else {
            format!("No commits touch {path}, and there is no such file.")
        }
    } else {
        let title = format!(
            "History for {path} ({} commits, follows renames)",
            commits.len()
        );
        format_commits(&title, &commits)
    }))
}

pub(crate) fn get_git_blame(runtime: &Runtime, args: &Args) -> ToolResult {
    blame(runtime, args).unwrap_or_else(|reply| reply)
}

fn blame(runtime: &Runtime, args: &Args) -> Reply {
    require(args, "file_path")?;
    let git = analyzer(runtime)?;
    let path = relative(runtime, args::string(args, "file_path", ""))?;
    let asked_start = args::int(args, "start_line", 0);
    let asked_end = args::int(args, "end_line", 0);
    let (mut start, mut end) = (asked_start.max(0), asked_end.max(0));
    if start == 0 && end > 0 {
        start = 1;
    }
    if start > 0 && end > 0 && end < start {
        return Err(ToolResult::error(format!(
            "end_line ({end}) must be >= start_line ({start})"
        )));
    }
    // Cap unbounded blame at 200 lines, and bounded blame at 401.
    if start == 0 && end == 0 {
        (start, end) = (1, 200);
    } else if end - start > 400 {
        end = start.saturating_add(400);
    }
    let file = runtime.config().project_path.join(&path);
    if file.is_dir() {
        return Err(ToolResult::error(format!(
            "{path} is a directory; git blame needs a file."
        )));
    }
    let line = |n: i64| usize::try_from(n).unwrap_or(0);
    let mut result = git.get_blame_lines(&path, line(start), line(end));
    // A file shorter than the default range is retried without one.
    if result.is_err() && asked_start == 0 && asked_end == 0 {
        result = git.get_blame_lines(&path, 0, 0);
    }
    let lines = result.map_err(|e| {
        // git words this in several ways: untracked, never there, deleted.
        if !file.exists() {
            ToolResult::error(format!(
                "No such file: {path}. get_file_history shows the commits of a deleted file."
            ))
        } else if e.to_string().contains("no such path") {
            ToolResult::error(format!(
                "{path} has no committed history (it is new or untracked), so there is nothing to blame."
            ))
        } else {
            failed("get git blame")(e)
        }
    })?;
    if lines.is_empty() {
        return Ok(ToolResult::text(format!(
            "No blame information for {path}."
        )));
    }

    // Lines of one commit in a row are listed under it, and its message is
    // given the first time only.
    let mut out = format!(
        "Git blame for {path} ({} lines; each commit is followed by its lines):\n",
        lines.len()
    );
    let mut previous = "";
    let mut described = HashSet::new();
    for blamed in lines.iter().take(400) {
        if previous != blamed.hash {
            let date = blamed
                .date
                .map(|d| d.format("%Y-%m-%d").to_string())
                .unwrap_or_default();
            let _ = write!(
                out,
                "\n{} {date} {}",
                short_hash(&blamed.hash),
                blamed.author
            );
            if described.insert(&blamed.hash) && !blamed.summary.is_empty() {
                let _ = write!(out, ": {}", truncate(&blamed.summary, 100));
            }
            out.push('\n');
        }
        let _ = writeln!(out, "{}| {}", blamed.line, blamed.code);
        previous = &blamed.hash;
    }
    if lines.len() > 400 {
        let _ = write!(
            out,
            "\n... +{} more lines (pass start_line/end_line to inspect further)\n",
            lines.len() - 400
        );
    }
    Ok(ToolResult::text(out))
}

struct Hotspot {
    churn: crate::git::FileChurn,
    /// Lines, symbols, highest complexity, and dependents of an indexed file.
    indexed: Option<(usize, usize, usize, usize)>,
    score: f64,
}

pub(crate) fn get_code_hotspots(runtime: &Runtime, args: &Args) -> ToolResult {
    hotspots(runtime, args).unwrap_or_else(|reply| reply)
}

fn hotspots(runtime: &Runtime, args: &Args) -> Reply {
    let git = analyzer(runtime)?;
    let index = runtime.fresh_index().map_err(ToolResult::error)?;
    let days = args::bounded(args, "days", 90, 1, 3650);
    let limit = args::bounded(args, "limit", 15, 1, 50);
    let churn = git
        .get_file_churn(days, limit * 3)
        .map_err(failed("compute git churn"))?;
    if churn.is_empty() {
        return Ok(ToolResult::text(format!(
            "No file changes found in the last {days} days."
        )));
    }

    let mut spots: Vec<Hotspot> = churn
        .into_iter()
        .map(|churn| {
            let indexed = index.get_file_info(&churn.path).map(|file| {
                let complexity = function_complexity(&file)
                    .iter()
                    .map(|f| f.complexity)
                    .max()
                    .unwrap_or(0);
                (
                    file.content.matches('\n').count() + 1,
                    file.symbols.len(),
                    complexity,
                    index.get_related(&file.path, 1, "dependents").len(),
                )
            });
            // Churn frequency and volume, weighted by complexity and fan-in.
            let (_, _, complexity, dependents) = indexed.unwrap_or_default();
            let score = (churn.commits * 12 + churn.additions + churn.deletions) as f64
                * (1.0 + complexity as f64 / 10.0)
                * (1.0 + dependents as f64 * 0.15);
            Hotspot {
                churn,
                indexed,
                score,
            }
        })
        .collect();
    spots.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.churn.path.cmp(&b.churn.path))
    });
    spots.truncate(limit);

    let mut out = format!(
        "Code hotspots (last {days} days, top {} by churn x complexity x fan-in):\n\n",
        spots.len()
    );
    for (number, spot) in spots.iter().enumerate() {
        let _ = writeln!(out, "{}. {}", number + 1, spot.churn.path);
        let _ = write!(
            out,
            "   churn: {} commit(s), +{}/-{} lines",
            spot.churn.commits, spot.churn.additions, spot.churn.deletions
        );
        if let Some((lines, symbols, complexity, dependents)) = spot.indexed {
            // No function, so no complexity to report rather than zero.
            let complexity = match complexity {
                0 => String::new(),
                highest => format!(" | max complexity: {highest}"),
            };
            let _ = write!(
                out,
                " | size: {lines} lines, {symbols} symbols{complexity} | used by: {dependents}"
            );
        }
        out.push('\n');
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn search_commits(runtime: &Runtime, args: &Args) -> ToolResult {
    matching_commits(runtime, args).unwrap_or_else(|reply| reply)
}

fn matching_commits(runtime: &Runtime, args: &Args) -> Reply {
    require(args, "query")?;
    let git = analyzer(runtime)?;
    let query = args::string(args, "query", "");
    let commits = git
        .search_commits(query, args::bounded(args, "limit", 10, 1, 200))
        .map_err(failed("search commits"))?;
    Ok(ToolResult::text(if commits.is_empty() {
        format!("No commit messages match {}", quote(query))
    } else {
        let title = format!("Commits matching {} ({})", quote(query), commits.len());
        format_commits(&title, &commits)
    }))
}

pub(crate) fn get_contributors(runtime: &Runtime, _: &Args) -> ToolResult {
    contributors(runtime).unwrap_or_else(|reply| reply)
}

fn contributors(runtime: &Runtime) -> Reply {
    let counts = analyzer(runtime)?
        .get_contributors()
        .map_err(failed("get contributors"))?;
    if counts.is_empty() {
        return Ok(ToolResult::text("No contributors found"));
    }
    // Stable, so names stay in order among equal counts.
    let mut ordered: Vec<(String, usize)> = counts.into_iter().collect();
    ordered.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let mut out = format!("Contributors ({}):\n\n", ordered.len());
    for (name, count) in ordered.iter().take(100) {
        let _ = writeln!(out, "  {name}: {count} commits");
    }
    if ordered.len() > 100 {
        let _ = writeln!(out, "  ... {} more", ordered.len() - 100);
    }
    Ok(ToolResult::text(out))
}

pub(crate) fn get_diff(runtime: &Runtime, args: &Args) -> ToolResult {
    diff(runtime, args).unwrap_or_else(|reply| reply)
}

fn diff(runtime: &Runtime, args: &Args) -> Reply {
    let git = analyzer(runtime)?;
    let file_path = args::string(args, "file_path", "");
    let path = match file_path {
        "" => None,
        path => Some(relative(runtime, path)?),
    };
    let paths: Vec<&str> = path.iter().map(String::as_str).collect();
    let diff = git
        .get_diff(
            args::string(args, "from", ""),
            args::string(args, "to", ""),
            &paths,
        )
        .map_err(failed("get diff"))?;
    if diff.trim().is_empty() {
        return Ok(ToolResult::text("No differences."));
    }
    Ok(ToolResult {
        text: cap_output(
            diff,
            MAX_DIFF_CHARS,
            "pass file_path or a narrower from/to range",
        ),
        is_error: false,
    })
}

pub(crate) fn get_changed_files(runtime: &Runtime, args: &Args) -> ToolResult {
    changed_files(runtime, args).unwrap_or_else(|reply| reply)
}

fn changed_files(runtime: &Runtime, args: &Args) -> Reply {
    require(args, "commit_hash")?;
    let git = analyzer(runtime)?;
    let commit = args::string(args, "commit_hash", "");
    let changes = git
        .get_changed_files(commit)
        .map_err(failed("get changed files"))?;
    if changes.is_empty() {
        return Ok(ToolResult::text(format!(
            "Commit {commit} changes no files."
        )));
    }
    let mut out = format!(
        "Files changed in {} ({}):\n\n",
        short_hash(commit),
        changes.len()
    );
    for change in &changes {
        let _ = writeln!(out, "  {}: {}", change.kind, change.file);
    }
    Ok(ToolResult::text(out))
}
