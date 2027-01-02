//! The tool table: names, descriptions, input schemas, and handlers, in
//! registration order.

use serde_json::Value;

use super::args::{self, Args};
use super::handlers::{analysis, git, impact, lifecycle, navigation, projects, review, sessions};
use super::json::Json;
use super::{Runtime, ToolResult};

type Handler = fn(&Runtime, &Args) -> ToolResult;

struct Param {
    name: &'static str,
    kind: &'static str,
    description: &'static str,
}

const fn text(name: &'static str, description: &'static str) -> Param {
    Param {
        name,
        kind: "string",
        description,
    }
}

const fn number(name: &'static str, description: &'static str) -> Param {
    Param {
        name,
        kind: "number",
        description,
    }
}

const fn flag(name: &'static str, description: &'static str) -> Param {
    Param {
        name,
        kind: "boolean",
        description,
    }
}

/// What a tool touches, which decides what may run beside it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Access {
    /// Only its arguments, the files on disk, and git: no state of the server.
    Free,
    /// Reads the index, sessions, or project history.
    Read,
    /// Changes them.
    Write,
}

pub(super) struct Tool {
    pub name: &'static str,
    pub access: Access,
    description: &'static str,
    params: &'static [Param],
    required: &'static [&'static str],
    pub handler: Handler,
}

pub(super) const TOOLS: [Tool; 36] = [
    Tool {
        name: "get_repo_map",
        access: Access::Read,
        description: "Repository skeleton: files central to the import graph first, with symbol signatures, within a token budget.",
        params: &[
            text("focus_files", "Comma-separated files to rank toward"),
            number("max_files", "Default 40"),
            number("max_tokens", "Default 3000"),
            text("scope", "Directory to map"),
        ],
        required: &[],
        handler: navigation::get_repo_map,
    },
    Tool {
        name: "find_symbol",
        access: Access::Read,
        description: "Find definitions (functions, methods, types, classes, interfaces, enums, traits) with signatures, line ranges and doc comments.",
        params: &[
            flag("exported_only", "Only exported/public symbols"),
            flag("include_body", "Include each symbol's source"),
            text("kind", "function, method, type, struct, class, interface, enum, trait or constant"),
            text("language", "e.g. go, ts, py, rs, java, cpp"),
            number("limit", "Default 20"),
            text("query", "Name, partial name, or qualified name (Store.Save, Parser::parse)"),
            text("scope", "Directory or file"),
        ],
        required: &["query"],
        handler: navigation::find_symbol,
    },
    Tool {
        name: "find_references",
        access: Access::Read,
        description: "Where a symbol is used: calls and references outside comments and strings, with the enclosing function. Uses that imports and syntax show are something else are left out and counted; also names the test files that reach it only through its callers. With --lsp, language servers decide.",
        params: &[
            text("file_path", "Defining file, listed first with its importers. Type.name also picks one of several definitions"),
            flag("include_tests", "Include references inside test files (default true)"),
            text("kind", "Filter usages: all (default), call, import, or reference"),
            number("limit", "Maximum references to return outside tests, and in tests (default 60 and 40)"),
            text("scope", "Optional directory to restrict the search to"),
            text("symbol", "Name or qualified name (Save, Store.Save, Store::Save)"),
        ],
        required: &["symbol"],
        handler: navigation::find_references,
    },
    Tool {
        name: "analyze_impact",
        access: Access::Read,
        description: "Trace call graphs and blast radius for a file or symbol: upstream callers hop by hop with affected tests and risk level (default), downstream callees invoked by the target (direction='callees'), or both (direction='both'). Follows interface and base methods.",
        params: &[
            number("depth", "Call hops to follow (default 2)"),
            text("direction", "callers (default), callees (downstream calls made by the target), or both"),
            text("file_path", "Target file to analyze"),
            number("limit", "List up to this many of each kind; over 200, also wait until every caller is followed"),
            text("symbol", "Optional symbol in the file, such as Save or Store.Save; without it, the file's symbols are followed together"),
        ],
        required: &["file_path"],
        handler: impact::analyze_impact,
    },
    Tool {
        name: "review_changes",
        access: Access::Read,
        description: "Review uncommitted changes or a commit range in one call: changed files and symbols, outside callers, affected tests, and heuristic findings on changed lines.",
        params: &[
            text("from", "Base ref (default HEAD, or the parent of 'to')"),
            flag("include_analysis", "Security and quality checks on changed lines (default true)"),
            text("to", "Target ref; omit or WORKTREE for uncommitted changes. 'from' may also be a..b"),
        ],
        required: &[],
        handler: review::review_changes,
    },
    Tool {
        name: "search_codebase",
        access: Access::Read,
        description: "Ranked search of paths, symbols and contents: words, identifiers, globs (*.test.ts) or regex. For a task description, files changed by similar past commits rank higher.",
        params: &[
            text("exclude", "Comma-separated path substrings or globs, e.g. '*_test.go,vendor'"),
            text("language", "e.g. go, ts, js, py, rs, java, cpp"),
            number("limit", "Files (default 10)"),
            text("query", "Words, identifier, file glob (searched as text if no file matches), or regex"),
            flag("regex", "Treat query as a Go RE2 regex; ^ and $ match per line"),
            text("scope", "Directory or file"),
        ],
        required: &["query"],
        handler: navigation::search_codebase,
    },
    Tool {
        name: "get_task_context",
        access: Access::Read,
        description: "Best first call for a task: the most relevant code within a token budget (whole files, excerpts, outlines), ranked by the task's words, similar past commits and imports, plus names of further files and tests.",
        params: &[
            flag("exclude_tests", "Leave test files out"),
            text("file_path", "File the task centers on; it and its imports/importers come first"),
            number("max_files", "Files shown with code (default 12)"),
            number("max_tokens", "Output budget (default 8000)"),
            text("scope", "Directory to search"),
            text("task", "What you want to do, e.g. 'add retry to the HTTP client'"),
        ],
        required: &[],
        handler: navigation::get_task_context,
    },
    Tool {
        name: "get_related_files",
        access: Access::Read,
        description: "Files a file imports and files that import it.",
        params: &[
            number("depth", "Import hops (default 2)"),
            text("direction", "both (default), dependencies or dependents"),
            text("file_path", ""),
        ],
        required: &["file_path"],
        handler: navigation::get_related_files,
    },
    Tool {
        name: "get_project_graph",
        access: Access::Read,
        description: "File counts per directory, then each file's language, symbol count and local import counts.",
        params: &[
            number("limit", "Files (default 100)"),
            text("scope", "Directory"),
        ],
        required: &[],
        handler: navigation::get_project_graph,
    },
    Tool {
        name: "index_project",
        access: Access::Write,
        description: "Rescan the project or a directory and report what changed. Rarely needed: queries refresh the index themselves.",
        params: &[text("path", "Directory (default: whole project)")],
        required: &[],
        handler: navigation::index_project,
    },
    Tool {
        name: "get_file_context",
        access: Access::Read,
        description: "One file's structure: imports, exports, local dependencies and dependents, symbols with signatures, line ranges and docs, recent commits.",
        params: &[
            text("context_type", "all (default), imports, exports or dependencies"),
            text("file_path", ""),
        ],
        required: &["file_path"],
        handler: navigation::get_file_context,
    },
    Tool {
        name: "create_session",
        access: Access::Write,
        description: "Start a conversation session for this project; sessions survive server restarts.",
        params: &[text("project_id", "Label only (default: project path)")],
        required: &[],
        handler: sessions::create_session,
    },
    Tool {
        name: "get_session",
        access: Access::Read,
        description: "A session's metadata and latest message.",
        params: &[text("session_id", "")],
        required: &["session_id"],
        handler: sessions::get_session,
    },
    Tool {
        name: "list_sessions",
        access: Access::Read,
        description: "Sessions, latest first, with a preview of each last message.",
        params: &[number("limit", "Default 20")],
        required: &[],
        handler: sessions::list_sessions,
    },
    Tool {
        name: "add_message",
        access: Access::Write,
        description: "Append a message (max 256 KiB) to a session, saved before returning.",
        params: &[
            text("content", ""),
            text("role", "user or assistant"),
            text("session_id", ""),
        ],
        required: &["session_id", "role", "content"],
        handler: sessions::add_message,
    },
    Tool {
        name: "get_conversation_history",
        access: Access::Read,
        description: "A session's messages.",
        params: &[
            number("limit", "Only the latest N"),
            text("session_id", ""),
        ],
        required: &["session_id"],
        handler: sessions::get_conversation_history,
    },
    Tool {
        name: "get_token_stats",
        access: Access::Read,
        description: "Token size of the indexed code by language, largest files and index status.",
        params: &[],
        required: &[],
        handler: analysis::get_token_stats,
    },
    Tool {
        name: "detect_monorepo",
        access: Access::Free,
        description: "Find sub-projects (go.mod, package.json, Cargo.toml, pyproject.toml, ...) and the monorepo tool in use.",
        params: &[text("path", "Default: project root")],
        required: &[],
        handler: projects::detect_monorepo,
    },
    Tool {
        name: "analyze_code",
        access: Access::Read,
        description: "Static analysis of one file: purpose (from its path), complexity per function, heuristic security and quality findings (hardcoded secrets, injection, insecure TLS, weak hashes, ignored errors, unclosed resources, deep nesting), duplicate blocks, refactoring hints.",
        params: &[
            text("file_path", ""),
            flag("include_patterns", "Detect issues (default true)"),
            flag("include_summary", "Summary and complexity (default true)"),
        ],
        required: &["file_path"],
        handler: analysis::analyze_code,
    },
    Tool {
        name: "semantic_search",
        access: Access::Read,
        description: "Search by topic, e.g. 'authentication' or 'error handling': adds related terms from a fixed lexicon, then ranks with BM25. Lexical, not embeddings.",
        params: &[
            text("file_path", "Directory or file"),
            number("limit", "Default 10"),
            text("query", "Topic or description"),
        ],
        required: &["query"],
        handler: analysis::semantic_search,
    },
    Tool {
        name: "get_code_summary",
        access: Access::Read,
        description: "One file in brief: language, line count, purpose (from its path), keyword topics, symbol signatures.",
        params: &[text("file_path", "")],
        required: &["file_path"],
        handler: analysis::get_code_summary,
    },
    Tool {
        name: "detect_patterns",
        access: Access::Read,
        description: "Security, quality, style and maintainability findings in one file.",
        params: &[
            text("category", "all (default), security, quality, style or maintainability"),
            text("file_path", ""),
        ],
        required: &["file_path"],
        handler: analysis::detect_patterns,
    },
    Tool {
        name: "get_git_info",
        access: Access::Free,
        description: "Repository root, current branch, remotes, branches and uncommitted changes.",
        params: &[],
        required: &[],
        handler: git::get_git_info,
    },
    Tool {
        name: "get_commits",
        access: Access::Free,
        description: "Recent commits on the current branch.",
        params: &[number("limit", "Default 10")],
        required: &[],
        handler: git::get_commits,
    },
    Tool {
        name: "get_file_history",
        access: Access::Free,
        description: "Commits that touched a file, following renames.",
        params: &[
            text("file_path", ""),
            number("limit", "Default 10"),
        ],
        required: &["file_path"],
        handler: git::get_file_history,
    },
    Tool {
        name: "get_git_blame",
        access: Access::Free,
        description: "Blame of a file (lines 1-200 by default): commit, author, date, summary and code.",
        params: &[
            number("end_line", "1-based, inclusive"),
            text("file_path", ""),
            number("start_line", "1-based"),
        ],
        required: &["file_path"],
        handler: git::get_git_blame,
    },
    Tool {
        name: "get_code_hotspots",
        access: Access::Read,
        description: "Files ranked by git churn, weighted by their most complex function and number of importers.",
        params: &[
            number("days", "Lookback (default 90)"),
            number("limit", "Default 15"),
        ],
        required: &[],
        handler: git::get_code_hotspots,
    },
    Tool {
        name: "search_commits",
        access: Access::Free,
        description: "Commits on any branch whose message contains the text, ignoring case.",
        params: &[
            number("limit", "Default 10"),
            text("query", ""),
        ],
        required: &["query"],
        handler: git::search_commits,
    },
    Tool {
        name: "get_contributors",
        access: Access::Free,
        description: "Commit counts per author on the current branch.",
        params: &[],
        required: &[],
        handler: git::get_contributors,
    },
    Tool {
        name: "get_diff",
        access: Access::Free,
        description: "Unified diff, capped at 60,000 characters. No arguments: the last commit.",
        params: &[
            text("file_path", "Limit to a file or directory"),
            text("from", "Base ref (default: parent of 'to')"),
            text("to", "Target ref (default HEAD), or WORKTREE for uncommitted changes since from (default HEAD)"),
        ],
        required: &[],
        handler: git::get_diff,
    },
    Tool {
        name: "get_changed_files",
        access: Access::Free,
        description: "Files a commit added, modified, deleted or renamed (merges: against the first parent).",
        params: &[text("commit_hash", "Hash or ref, e.g. HEAD~1")],
        required: &["commit_hash"],
        handler: git::get_changed_files,
    },
    Tool {
        name: "list_projects",
        access: Access::Read,
        description: "Projects on this machine that have been indexed or have sessions.",
        params: &[number("limit", "Default 10")],
        required: &[],
        handler: projects::list_projects,
    },
    Tool {
        name: "search_projects",
        access: Access::Read,
        description: "Search those projects by name, path, language or work note.",
        params: &[text("query", "")],
        required: &["query"],
        handler: projects::search_projects,
    },
    Tool {
        name: "get_project_activity",
        access: Access::Read,
        description: "Sessions, indexing and work notes of a project.",
        params: &[text("path", "Directory in this project (default: root)")],
        required: &[],
        handler: projects::get_project_activity,
    },
    Tool {
        name: "sync_after_edit",
        access: Access::Write,
        description: "Call after editing files: refreshes the index, runs heuristic security/quality checks on the touched files (older findings included), lists dependents, affected tests and import cycles, and records a session note.",
        params: &[
            text("files", "Comma-separated changed or deleted paths (default: git's uncommitted changes)"),
            flag("record_memory", "Save summary and counts as a session note and in project history (default true)"),
            flag("run_checks", "Report findings, dependents and tests (default true)"),
            text("summary", "What changed, kept for later sessions"),
        ],
        required: &[],
        handler: lifecycle::sync_after_edit,
    },
    Tool {
        name: "get_harness_brief",
        access: Access::Read,
        description: "Start-of-session brief: map of the most central files (at most 20), recent session notes, git status, index health.",
        params: &[number("max_tokens", "Default 2500, 500-12000")],
        required: &[],
        handler: lifecycle::get_harness_brief,
    },
];

/// How the tool called `name` shares the server's state.
pub(super) fn access(name: &str) -> Access {
    let tool = TOOLS.iter().find(|t| t.name == name);
    tool.map_or(Access::Write, |t| t.access)
}

/// The registered name equal to `name`.
pub(super) fn find(name: &str) -> Option<&'static str> {
    TOOLS.iter().map(|t| t.name).find(|known| *known == name)
}

/// The tools listed with `--tools core`: what the instructions and the harness
/// rules ask an agent to use. The others still answer when called.
/// Tools removed in 3.0, and what does their job now, for clients and rule
/// files that still name them.
pub(super) const REMOVED: [(&str, &str); 4] = [
    (
        "estimate_tokens",
        "get_token_stats reports the size of the indexed code",
    ),
    (
        "optimize_context",
        "get_task_context packs code into a token budget",
    ),
    (
        "get_project_info",
        "detect_monorepo(path) describes a directory",
    ),
    (
        "register_project",
        "sync_after_edit(summary) records recent work",
    ),
];

/// Why there is no tool called `name`.
pub(super) fn not_found(name: &str) -> String {
    match REMOVED.iter().find(|(removed, _)| *removed == name) {
        Some((_, instead)) => format!("tool '{name}' not found: removed in 3.0; {instead}"),
        None => format!("tool '{name}' not found: tool not found"),
    }
}

pub const CORE_TOOLS: [&str; 10] = [
    "analyze_impact",
    "find_references",
    "find_symbol",
    "get_file_context",
    "get_harness_brief",
    "get_task_context",
    "review_changes",
    "search_codebase",
    "semantic_search",
    "sync_after_edit",
];

/// The `tools/list` entries, sorted by name.
pub(super) fn listing() -> Vec<(&'static str, Json)> {
    let mut tools: Vec<&Tool> = TOOLS.iter().collect();
    tools.sort_by_key(|t| t.name);
    tools.into_iter().map(|t| (t.name, t.entry())).collect()
}

/// The string parameters that also take an array of strings.
const LISTS: [&str; 3] = ["exclude", "files", "focus_files"];

/// Arguments a handler reads that are not listed: older names it still takes.
const UNLISTED: [(&str, &str); 1] = [("semantic_search", "scope")];

/// The schema type ("string", "number", "boolean") of `param` on `tool`, if known.
pub(super) fn param_kind(tool: &str, param: &str) -> Option<&'static str> {
    let tool = TOOLS.iter().find(|t| t.name == tool)?;
    tool.params
        .iter()
        .find(|p| p.name == param)
        .map(|p| p.kind)
        .or_else(|| UNLISTED.contains(&(tool.name, param)).then_some("string"))
}

/// Whether `param` on `tool` accepts a JSON array of strings as well as a string.
pub(super) fn param_accepts_list(tool: &str, param: &str) -> bool {
    TOOLS.iter().any(|t| t.name == tool && t.has_param(param)) && LISTS.contains(&param)
}

impl Tool {
    pub(super) fn has_param(&self, name: &str) -> bool {
        self.params.iter().any(|p| p.name == name)
    }

    /// A note naming the arguments of a call that have no effect, or "".
    pub(super) fn ignored(&self, args: &Args) -> String {
        let mut unused = Vec::new();
        for (name, value) in args.iter().filter(|(_, value)| !value.is_null()) {
            let Some(param) = self.params.iter().find(|p| p.name == name) else {
                if !UNLISTED.contains(&(self.name, name.as_str())) {
                    unused.push(format!("{name} (no such parameter)"));
                }
                continue;
            };
            // Read the same whatever the default: the value was understood.
            let read = match param.kind {
                "number" => args::int(args, name, 0) == args::int(args, name, 1),
                "boolean" => args::flag(args, name, false) == args::flag(args, name, true),
                _ => match value {
                    Value::Array(items) => {
                        LISTS.contains(&param.name) && items.iter().all(Value::is_string)
                    }
                    other => other.is_string(),
                },
            };
            if !read {
                unused.push(format!("{name} (not a {})", param.kind));
            }
        }
        if unused.is_empty() {
            return String::new();
        }
        let names: Vec<&str> = self.params.iter().map(|p| p.name).collect();
        let takes = match names.as_slice() {
            [] => "no arguments".to_string(),
            names => names.join(", "),
        };
        format!(
            "\n\nNote: ignored {}. {} takes: {takes}.",
            unused.join(", "),
            self.name
        )
    }

    fn entry(&self) -> Json {
        let properties = self
            .params
            .iter()
            .map(|p| {
                let kind = ("type", p.kind.into());
                let property = if p.description.is_empty() {
                    Json::object([kind])
                } else {
                    Json::object([("description", p.description.into()), kind])
                };
                (p.name.to_string(), property)
            })
            .collect();
        // Hosts decide from these what to run without asking. No tool edits or
        // deletes the user's files, or talks to anything outside this machine.
        let read_only = self.access != Access::Write;
        let idempotent = read_only || self.name == "index_project";
        let annotations = Json::object([
            ("readOnlyHint", read_only.into()),
            ("destructiveHint", false.into()),
            ("idempotentHint", idempotent.into()),
            ("openWorldHint", false.into()),
        ]);
        let mut schema = vec![("properties".to_string(), Json::Object(properties))];
        if !self.required.is_empty() {
            schema.push(("required".to_string(), Json::strings(self.required)));
        }
        schema.push(("type".to_string(), "object".into()));
        Json::object([
            ("annotations", annotations),
            ("description", self.description.into()),
            ("inputSchema", Json::Object(schema)),
            ("name", self.name.into()),
        ])
    }
}
