//! The tool table: names, descriptions, input schemas, and handlers, in
//! registration order.

use super::args::Args;
use super::handlers::{analysis, git, lifecycle, navigation, projects, review, sessions};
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

pub(super) const TOOLS: [Tool; 40] = [
    Tool {
        name: "get_repo_map",
        access: Access::Read,
        description: "Architectural skeleton of the repository ranked by PageRank centrality over the local import graph, showing top files and public symbol signatures within a token budget.",
        params: &[
            text("focus_files", "Optional comma-separated file paths to bias centrality toward"),
            number("max_files", "Maximum files to include (default 40, max 150)"),
            number("max_tokens", "Token budget for the map (default 3000, max 30000)"),
            text("scope", "Optional directory to restrict the map to"),
        ],
        required: &[],
        handler: navigation::get_repo_map,
    },
    Tool {
        name: "find_symbol",
        access: Access::Read,
        description: "Find symbol definitions (functions, methods, structs, classes, interfaces, types, enums, traits) across the codebase with signatures, line ranges, doc comments, and optional source body.",
        params: &[
            flag("exported_only", "Only return exported/public symbols (default false)"),
            flag("include_body", "Include full source body of matched symbols (default false)"),
            text("kind", "Optional filter: function, method, type, struct, class, interface, enum, trait, constant"),
            text("language", "Optional language filter (e.g. go, ts, py, rs, java, cpp)"),
            number("limit", "Maximum symbols to return (default 20, max 100)"),
            text("query", "Symbol name, partial name, or qualified name such as Store.Save or Parser::parse"),
            text("scope", "Optional directory or file to search within"),
        ],
        required: &["query"],
        handler: navigation::find_symbol,
    },
    Tool {
        name: "find_references",
        access: Access::Read,
        description: "Find all word-boundary references and call sites of a symbol across the indexed codebase, skipping comments and strings, and tagging each hit with its enclosing caller symbol. Type-aware through language servers when the server runs with --lsp.",
        params: &[
            text("file_path", "Optional defining file path to prioritize its importers"),
            flag("include_tests", "Include references inside test files (default true)"),
            number("limit", "Maximum non-test references to return (default 60, max 300)"),
            text("scope", "Optional directory to restrict the search to"),
            text("symbol", "Symbol name or qualified name (e.g. Save or Store.Save)"),
        ],
        required: &["symbol"],
        handler: navigation::find_references,
    },
    Tool {
        name: "analyze_impact",
        access: Access::Read,
        description: "Blast-radius analysis before modifying a file or symbol: direct and transitive dependents, symbol callers, affected test files, git co-change coupling, and risk level.",
        params: &[
            number("depth", "Maximum transitive dependent hops (default 3, max 6)"),
            text("file_path", "Target file to analyze"),
            text("symbol", "Optional symbol inside the file to trace exact callers"),
        ],
        required: &["file_path"],
        handler: navigation::analyze_impact,
    },
    Tool {
        name: "review_changes",
        access: Access::Read,
        description: "One-shot change review of uncommitted worktree changes or a commit/branch range: changed hunks, modified symbols, external callers, affected tests, and static analysis findings.",
        params: &[
            text("from", "Base ref (default HEAD when reviewing WORKTREE, or parent of 'to')"),
            flag("include_analysis", "Run security & maintainability checks on changed files (default true)"),
            text("to", "Target ref (default WORKTREE for uncommitted changes, or HEAD/branch/commit)"),
        ],
        required: &[],
        handler: review::review_changes,
    },
    Tool {
        name: "search_codebase",
        access: Access::Read,
        description: "Ranked search over file paths, symbol definitions, and file contents. Supports identifiers, phrases, globs (*.test.ts), language/exclude filters, and regular expressions (regex=true).",
        params: &[
            text("exclude", "Optional comma-separated path substrings or globs to exclude (e.g. '*_test.go,vendor')"),
            text("language", "Optional language filter (e.g. go, ts, js, py, rs, java, cpp)"),
            number("limit", "Maximum files to return (default 10, max 100)"),
            text("query", "Identifier, words, glob pattern, or regex pattern (with regex=true)"),
            flag("regex", "Treat query as a Go RE2 regular expression instead of ranked terms (default false)"),
            text("scope", "Directory or file to search within (relative to the project)"),
        ],
        required: &["query"],
        handler: navigation::search_codebase,
    },
    Tool {
        name: "get_task_context",
        access: Access::Read,
        description: "Best first call for a new task. Finds relevant code using ranked search + 1-hop import graph expansion and packs it into a token budget using full files, symbol-boundary excerpts, and signature outlines.",
        params: &[
            flag("exclude_tests", "Exclude test files from packed context (default false)"),
            text("file_path", "Optional file the task centers on; it and its imports/importers are prioritized"),
            number("max_files", "Maximum files to include (default 12)"),
            number("max_tokens", "Token budget for the returned code (default 8000, max 100000)"),
            text("scope", "Optional directory to restrict context candidates to"),
            text("task", "What you are trying to do, e.g. 'add retry to the HTTP client'"),
        ],
        required: &[],
        handler: navigation::get_task_context,
    },
    Tool {
        name: "get_related_files",
        access: Access::Read,
        description: "Files connected to a file through local imports: what it depends on and what uses it.",
        params: &[
            number("depth", "How many import hops to follow (default 2, max 8)"),
            text("direction", "both (default), dependencies, or dependents"),
            text("file_path", "File to start from"),
        ],
        required: &["file_path"],
        handler: navigation::get_related_files,
    },
    Tool {
        name: "get_project_graph",
        access: Access::Read,
        description: "Overview of indexed files grouped by directory, with language, symbol counts, and local import counts.",
        params: &[
            number("limit", "Maximum files to list (default 100)"),
            text("scope", "Directory to restrict the overview to"),
        ],
        required: &[],
        handler: navigation::get_project_graph,
    },
    Tool {
        name: "index_project",
        access: Access::Write,
        description: "Force a rescan of the project or one directory and report what changed. Normally unnecessary: queries refresh the index automatically.",
        params: &[text("path", "Directory inside the project to rescan (default: whole project)")],
        required: &[],
        handler: navigation::index_project,
    },
    Tool {
        name: "get_file_context",
        access: Access::Read,
        description: "Structure of one file: imports, exports, local dependencies, files that use it, symbols with signatures and line ranges, doc comments, and recent commits.",
        params: &[
            text("context_type", "all (default), imports, exports, or dependencies"),
            text("file_path", "File to describe"),
        ],
        required: &["file_path"],
        handler: navigation::get_file_context,
    },
    Tool {
        name: "create_session",
        access: Access::Write,
        description: "Start a persistent conversation session for this project. Sessions survive server restarts.",
        params: &[text("project_id", "Project identifier (defaults to the project path)")],
        required: &[],
        handler: sessions::create_session,
    },
    Tool {
        name: "get_session",
        access: Access::Read,
        description: "Show a session's metadata and its latest message.",
        params: &[text("session_id", "Session ID")],
        required: &["session_id"],
        handler: sessions::get_session,
    },
    Tool {
        name: "list_sessions",
        access: Access::Read,
        description: "List sessions, most recently updated first, with a preview of each last message.",
        params: &[number("limit", "Maximum sessions to list (default 20)")],
        required: &[],
        handler: sessions::list_sessions,
    },
    Tool {
        name: "add_message",
        access: Access::Write,
        description: "Append a message (up to 256 KiB) to a session. It is written to disk before the call returns.",
        params: &[
            text("content", "Message text"),
            text("role", "user or assistant"),
            text("session_id", "Session ID"),
        ],
        required: &["session_id", "role", "content"],
        handler: sessions::add_message,
    },
    Tool {
        name: "get_conversation_history",
        access: Access::Read,
        description: "Read the messages stored in a session.",
        params: &[
            number("limit", "Only return the most recent N messages"),
            text("session_id", "Session ID"),
        ],
        required: &["session_id"],
        handler: sessions::get_conversation_history,
    },
    Tool {
        name: "estimate_tokens",
        access: Access::Free,
        description: "Estimate the token count of text (fitted to common tokenizers; not exact).",
        params: &[text("text", "Text to measure")],
        required: &["text"],
        handler: analysis::estimate_tokens,
    },
    Tool {
        name: "optimize_context",
        access: Access::Free,
        description: "Shrink text: drop decorative comments and extra blank lines, then cut it to a token budget.",
        params: &[
            text("level", "low, medium (default), or high (high also removes ordinary comments)"),
            number("max_tokens", "Token budget (default 32000)"),
            text("text", "Text to optimize"),
        ],
        required: &["text"],
        handler: analysis::optimize_context,
    },
    Tool {
        name: "get_token_stats",
        access: Access::Read,
        description: "Size of the indexed code in tokens, by language, with the largest files and index status.",
        params: &[],
        required: &[],
        handler: analysis::get_token_stats,
    },
    Tool {
        name: "detect_monorepo",
        access: Access::Free,
        description: "Detect sub-projects (go.mod, package.json, Cargo.toml, pyproject.toml, ...) and the monorepo tool in use.",
        params: &[text("path", "Directory to inspect (default: project root)")],
        required: &[],
        handler: projects::detect_monorepo,
    },
    Tool {
        name: "get_project_info",
        access: Access::Free,
        description: "Describe one sub-project: type, language, and workspaces.",
        params: &[text("path", "Sub-project directory")],
        required: &["path"],
        handler: projects::get_project_info,
    },
    Tool {
        name: "analyze_code",
        access: Access::Read,
        description: "Static analysis of one file: purpose and complexity summary, security & quality issues (secrets, SQL/command injection, insecure TLS, weak crypto, swallowed errors, unclosed resources, deep nesting), cyclomatic complexity, duplicates, and refactoring hints.",
        params: &[
            text("file_path", "File to analyze"),
            flag("include_patterns", "Include issue detection (default true)"),
            flag("include_summary", "Include the summary (default true)"),
        ],
        required: &["file_path"],
        handler: analysis::analyze_code,
    },
    Tool {
        name: "semantic_search",
        access: Access::Read,
        description: "Concept-expanded lexical search: expands a topic such as 'authentication', 'database', 'networking', 'serialization', or 'error handling' into related terms using a curated lexicon and ranks matching files via BM25 (zero-dependency; not vector embeddings).",
        params: &[
            text("file_path", "Directory or file to search within"),
            number("limit", "Maximum files to return (default 10)"),
            text("query", "Concept or natural-language description"),
        ],
        required: &["query"],
        handler: analysis::semantic_search,
    },
    Tool {
        name: "get_code_summary",
        access: Access::Read,
        description: "Short summary of one file: language, size, purpose, detected concepts, and top-level symbol signatures.",
        params: &[text("file_path", "File to summarize")],
        required: &["file_path"],
        handler: analysis::get_code_summary,
    },
    Tool {
        name: "detect_patterns",
        access: Access::Read,
        description: "Pattern-based security, quality, style, and maintainability issue detection for one file.",
        params: &[
            text("category", "all (default), security, quality, style, or maintainability"),
            text("file_path", "File to analyze"),
        ],
        required: &["file_path"],
        handler: analysis::detect_patterns,
    },
    Tool {
        name: "get_git_info",
        access: Access::Free,
        description: "Repository root, active branch, remotes, branches, and uncommitted changes.",
        params: &[],
        required: &[],
        handler: git::get_git_info,
    },
    Tool {
        name: "get_commits",
        access: Access::Free,
        description: "Recent commits on the current branch.",
        params: &[number("limit", "Maximum commits (default 10, max 200)")],
        required: &[],
        handler: git::get_commits,
    },
    Tool {
        name: "get_file_history",
        access: Access::Free,
        description: "Commits that touched a file, following renames.",
        params: &[
            text("file_path", "File path"),
            number("limit", "Maximum commits (default 10)"),
        ],
        required: &["file_path"],
        handler: git::get_file_history,
    },
    Tool {
        name: "get_git_blame",
        access: Access::Free,
        description: "Structured git blame for a file or line range, showing commit hash, author, date, commit summary, and code.",
        params: &[
            number("end_line", "Optional 1-based end line (inclusive)"),
            text("file_path", "File path"),
            number("start_line", "Optional 1-based start line"),
        ],
        required: &["file_path"],
        handler: git::get_git_blame,
    },
    Tool {
        name: "get_code_hotspots",
        access: Access::Read,
        description: "Identify maintenance hotspots combining git churn (commit frequency + lines changed) with file size, symbol count, and cyclomatic complexity.",
        params: &[number("days", "Lookback window in days (default 90, max 3650)"), number("limit", "Maximum hotspot files to return (default 15, max 50)")],
        required: &[],
        handler: git::get_code_hotspots,
    },
    Tool {
        name: "search_commits",
        access: Access::Free,
        description: "Find commits whose message contains text (case-insensitive, all branches).",
        params: &[
            number("limit", "Maximum commits (default 10)"),
            text("query", "Text to look for in commit messages"),
        ],
        required: &["query"],
        handler: git::search_commits,
    },
    Tool {
        name: "get_contributors",
        access: Access::Free,
        description: "Commit counts per author.",
        params: &[],
        required: &[],
        handler: git::get_contributors,
    },
    Tool {
        name: "get_diff",
        access: Access::Free,
        description: "Unified diff. No arguments: the last commit. to=WORKTREE: uncommitted changes against from (default HEAD). Output is capped at 60,000 characters.",
        params: &[
            text("file_path", "Limit the diff to one file or directory"),
            text("from", "Base commit or ref (default: parent of 'to')"),
            text("to", "Target commit or ref (default HEAD), or WORKTREE for uncommitted changes"),
        ],
        required: &[],
        handler: git::get_diff,
    },
    Tool {
        name: "get_changed_files",
        access: Access::Free,
        description: "Files added, modified, deleted, or renamed by a commit (merges are compared with their first parent).",
        params: &[text("commit_hash", "Commit hash or ref such as HEAD~1")],
        required: &["commit_hash"],
        handler: git::get_changed_files,
    },
    Tool {
        name: "list_projects",
        access: Access::Read,
        description: "Projects this server has indexed or held sessions for, across all projects on this machine.",
        params: &[number("limit", "Maximum projects (default 10)")],
        required: &[],
        handler: projects::list_projects,
    },
    Tool {
        name: "search_projects",
        access: Access::Read,
        description: "Search project history by name, path, language, or recent-work note.",
        params: &[text("query", "Search text")],
        required: &["query"],
        handler: projects::search_projects,
    },
    Tool {
        name: "register_project",
        access: Access::Write,
        description: "Record the current project in the shared history with an optional note about recent work.",
        params: &[
            text("language", "Primary language (detected when omitted)"),
            text("last_work", "Short note about what was done, shown in list_projects"),
            text("path", "Project directory (default: project root)"),
        ],
        required: &[],
        handler: projects::register_project,
    },
    Tool {
        name: "get_project_activity",
        access: Access::Read,
        description: "Sessions, indexing, and recent-work notes for a project.",
        params: &[text("path", "Project directory (default: project root)")],
        required: &[],
        handler: projects::get_project_activity,
    },
    Tool {
        name: "sync_after_edit",
        access: Access::Write,
        description: "Autonomous post-edit lifecycle tool. Call automatically after modifying files to incrementally re-index changes, rebuild the import graph, check security/quality regressions, identify affected tests, and persist project memory without user intervention.",
        params: &[
            text("files", "Optional comma-separated list of modified/created/deleted file paths (auto-detected if omitted)"),
            flag("record_memory", "Persist summary and verification outcome into autonomous project memory (default true)"),
            flag("run_checks", "Run security and affected-test checks on touched files (default true)"),
            text("summary", "Short summary of the change completed by the AI assistant for persistent memory"),
        ],
        required: &[],
        handler: lifecycle::sync_after_edit,
    },
    Tool {
        name: "get_harness_brief",
        access: Access::Read,
        description: "Zero-input autonomous startup brief for AI coding harnesses: returns live architecture skeleton, recent AI session memory, git status, and index health in one call.",
        params: &[number("max_tokens", "Token budget for the brief (default 2500, max 12000)")],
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

/// The tools that answer from the index, whose replies say when it does not hold
/// every file. `index_project` words that itself.
pub(super) const INDEX_QUERIES: [&str; 15] = [
    "analyze_impact",
    "find_references",
    "find_symbol",
    "get_code_hotspots",
    "get_file_context",
    "get_harness_brief",
    "get_project_graph",
    "get_related_files",
    "get_repo_map",
    "get_task_context",
    "get_token_stats",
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

impl Tool {
    fn entry(&self) -> Json {
        let properties = self
            .params
            .iter()
            .map(|p| {
                let property = Json::object([
                    ("description", p.description.into()),
                    ("type", p.kind.into()),
                ]);
                (p.name.to_string(), property)
            })
            .collect();
        let annotations = Json::object([
            ("readOnlyHint", false.into()),
            ("destructiveHint", true.into()),
            ("idempotentHint", false.into()),
            ("openWorldHint", true.into()),
        ]);
        let schema = Json::object([
            ("properties", Json::Object(properties)),
            ("required", Json::strings(self.required)),
            ("type", "object".into()),
        ]);
        Json::object([
            ("annotations", annotations),
            ("description", self.description.into()),
            ("inputSchema", schema),
            ("name", self.name.into()),
        ])
    }
}
