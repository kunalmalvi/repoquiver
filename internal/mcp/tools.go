package mcp

import (
	"github.com/kunalmalvi/repoquiver/internal/config"
	"github.com/mark3labs/mcp-go/mcp"
	"github.com/mark3labs/mcp-go/server"
)

// Instructions is sent to MCP clients during initialization to guide AI coding
// harnesses on how to use RepoQuiver's codebase intelligence automatically.
const Instructions = `RepoQuiver is a local-first codebase intelligence MCP server (Tier 1 Go AST; Tier 2 JS/TS, Python, Rust; Tier 3 Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL). Where the host supports MCP instructions, rules, or hooks, operate RepoQuiver automatically without asking the user to manually index or refresh.

Recommended Agent Workflow:
1. SESSION START / ORIENTATION:
   - Read resource repoquiver://brief or call get_harness_brief() on your first turn in a repository to load the PageRank architecture map, recent session memory, active git state, and storage health in one call.
   - For any specific task, call get_task_context(task, file_path) before reading raw files manually.
2. NAVIGATION & SAFE EDITING:
   - Use find_symbol (supports Type.Method, kind/language filters, and include_body=true) and find_references to locate definitions and callers.
   - Use search_codebase (BM25, globs, regex=true) and semantic_search (concept-expanded lexical search).
   - Before modifying shared/core files, call analyze_impact(file_path, symbol) to check transitive dependents, callers, and affected tests.
3. POST-EDIT SYNCHRONIZATION:
   - Live filesystem watching updates the index automatically as files change on disk.
   - After finishing code edits, call sync_after_edit(files, summary) to incrementally re-index touched files, check local import cycles, run heuristic static checks, list affected tests, and record project memory for future sessions.

Notes: Token counts are fast approximations (~4 characters per token). Static findings are heuristic checks and do not replace dedicated SAST or test execution. Paths must stay inside the project and sensitive credential files (.env, private keys) are excluded.`

type toolSpec struct {
	tool    mcp.Tool
	handler server.ToolHandlerFunc
}

// RegisterTools initializes the runtime (if needed) and registers all 40 tools,
// 5 live MCP resources, and 3 workflow prompts.
func RegisterTools(s *server.MCPServer, cfg *config.Config) error {
	if err := Initialize(cfg); err != nil {
		return err
	}
	for _, spec := range toolSpecs() {
		s.AddTool(spec.tool, safe(spec.tool.Name, spec.handler))
	}

	// 5 live MCP resources
	s.AddResource(
		mcp.NewResource("repoquiver://brief", "Autonomous Project Brief",
			mcp.WithResourceDescription("Startup brief with PageRank architecture skeleton, storage persistence status, recent session memory, and git status."),
			mcp.WithMIMEType("text/markdown"),
		),
		handleResourceBrief,
	)
	s.AddResource(
		mcp.NewResource("repoquiver://repo-map", "PageRank Repository Map",
			mcp.WithResourceDescription("Token-budgeted architectural skeleton ranked by local import graph centrality."),
			mcp.WithMIMEType("text/plain"),
		),
		handleResourceRepoMap,
	)
	s.AddResource(
		mcp.NewResource("repoquiver://audit", "Repository Health & Audit",
			mcp.WithResourceDescription("JSON audit snapshot covering circular local imports, heuristic security/quality counts, storage persistence, and largest files."),
			mcp.WithMIMEType("application/json"),
		),
		handleResourceAudit,
	)
	s.AddResource(
		mcp.NewResource("repoquiver://sync-history", "Post-Edit Sync History",
			mcp.WithResourceDescription("JSON log of recent sync_after_edit runs, touched files, findings counts, and durations."),
			mcp.WithMIMEType("application/json"),
		),
		handleResourceSyncHistory,
	)
	s.AddResource(
		mcp.NewResource("repoquiver://git-status", "Live Git Worktree Status",
			mcp.WithResourceDescription("JSON snapshot of current branch and uncommitted modified, added, deleted, and untracked files."),
			mcp.WithMIMEType("application/json"),
		),
		handleResourceGitStatus,
	)

	// 3 workflow prompts
	s.AddPrompt(
		mcp.NewPrompt("autonomous-start",
			mcp.WithPromptDescription("Orient in a repository using RepoQuiver's architecture brief and task context packer before reading raw files."),
			mcp.WithArgument("task", mcp.ArgumentDescription("Optional development task description to focus context retrieval")),
		),
		handlePromptAutonomousStart,
	)
	s.AddPrompt(
		mcp.NewPrompt("safe-change-workflow",
			mcp.WithPromptDescription("Inspect blast radius, transitive dependents, symbol references, and affected tests before modifying a file or symbol."),
			mcp.WithArgument("file_path", mcp.RequiredArgument(), mcp.ArgumentDescription("Target file path relative to the repository root")),
			mcp.WithArgument("symbol", mcp.ArgumentDescription("Optional symbol name inside file_path to trace callers")),
		),
		handlePromptSafeChange,
	)
	s.AddPrompt(
		mcp.NewPrompt("post-edit-sync",
			mcp.WithPromptDescription("Run post-edit incremental synchronization, heuristic regression checks, import-cycle checks, and session memory recording."),
			mcp.WithArgument("files", mcp.ArgumentDescription("Optional comma-separated modified file paths")),
			mcp.WithArgument("summary", mcp.ArgumentDescription("Short summary of the completed change")),
		),
		handlePromptPostEditSync,
	)

	return nil
}

// ToolNames lists the registered tool names in registration order.
func ToolNames() []string {
	specs := toolSpecs()
	names := make([]string, len(specs))
	for index, spec := range specs {
		names[index] = spec.tool.Name
	}
	return names
}

// ResourceURIs lists the registered MCP resource URIs in registration order.
func ResourceURIs() []string {
	return []string{
		"repoquiver://brief",
		"repoquiver://repo-map",
		"repoquiver://audit",
		"repoquiver://sync-history",
		"repoquiver://git-status",
	}
}

// PromptNames lists the registered MCP prompt names in registration order.
func PromptNames() []string {
	return []string{
		"autonomous-start",
		"safe-change-workflow",
		"post-edit-sync",
	}
}

func toolSpecs() []toolSpec {
	str := func(name, description string, required bool) mcp.ToolOption {
		if required {
			return mcp.WithString(name, mcp.Required(), mcp.Description(description))
		}
		return mcp.WithString(name, mcp.Description(description))
	}
	num := func(name, description string) mcp.ToolOption {
		return mcp.WithNumber(name, mcp.Description(description))
	}
	boolean := func(name, description string) mcp.ToolOption {
		return mcp.WithBoolean(name, mcp.Description(description))
	}
	tool := func(name, description string, options ...mcp.ToolOption) mcp.Tool {
		return mcp.NewTool(name, append([]mcp.ToolOption{mcp.WithDescription(description)}, options...)...)
	}

	return []toolSpec{
		// Project intelligence & symbol navigation
		{tool("get_repo_map",
			"Architectural skeleton of the repository ranked by PageRank centrality over the local import graph, showing top files and public symbol signatures within a token budget.",
			str("scope", "Optional directory to restrict the map to", false),
			num("max_tokens", "Token budget for the map (default 3000, max 30000)"),
			num("max_files", "Maximum files to include (default 40, max 150)"),
			str("focus_files", "Optional comma-separated file paths to bias centrality toward", false),
		), handleGetRepoMap},
		{tool("find_symbol",
			"Find symbol definitions (functions, methods, structs, classes, interfaces, types, enums, traits) across the codebase with signatures, line ranges, doc comments, and optional source body.",
			str("query", "Symbol name, partial name, or qualified name such as Store.Save or Parser::parse", true),
			str("kind", "Optional filter: function, method, type, struct, class, interface, enum, trait, constant", false),
			str("scope", "Optional directory or file to search within", false),
			str("language", "Optional language filter (e.g. go, ts, py, rs, java, cpp)", false),
			boolean("exported_only", "Only return exported/public symbols (default false)"),
			boolean("include_body", "Include full source body of matched symbols (default false)"),
			num("limit", "Maximum symbols to return (default 20, max 100)"),
		), handleFindSymbol},
		{tool("find_references",
			"Find all word-boundary references and call sites of a symbol across the indexed codebase, skipping comments and strings, and tagging each hit with its enclosing caller symbol. Type-aware through language servers when the server runs with --lsp.",
			str("symbol", "Symbol name or qualified name (e.g. Save or Store.Save)", true),
			str("file_path", "Optional defining file path to prioritize its importers", false),
			str("scope", "Optional directory to restrict the search to", false),
			boolean("include_tests", "Include references inside test files (default true)"),
			num("limit", "Maximum non-test references to return (default 60, max 300)"),
		), handleFindReferences},
		{tool("analyze_impact",
			"Blast-radius analysis before modifying a file or symbol: direct and transitive dependents, symbol callers, affected test files, git co-change coupling, and risk level.",
			str("file_path", "Target file to analyze", true),
			str("symbol", "Optional symbol inside the file to trace exact callers", false),
			num("depth", "Maximum transitive dependent hops (default 3, max 6)"),
		), handleAnalyzeImpact},
		{tool("review_changes",
			"One-shot change review of uncommitted worktree changes or a commit/branch range: changed hunks, modified symbols, external callers, affected tests, and static analysis findings.",
			str("from", "Base ref (default HEAD when reviewing WORKTREE, or parent of 'to')", false),
			str("to", "Target ref (default WORKTREE for uncommitted changes, or HEAD/branch/commit)", false),
			boolean("include_analysis", "Run security & maintainability checks on changed files (default true)"),
		), handleReviewChanges},
		{tool("search_codebase",
			"Ranked search over file paths, symbol definitions, and file contents. Supports identifiers, phrases, globs (*.test.ts), language/exclude filters, and regular expressions (regex=true).",
			str("query", "Identifier, words, glob pattern, or regex pattern (with regex=true)", true),
			str("scope", "Directory or file to search within (relative to the project)", false),
			str("language", "Optional language filter (e.g. go, ts, js, py, rs, java, cpp)", false),
			str("exclude", "Optional comma-separated path substrings or globs to exclude (e.g. '*_test.go,vendor')", false),
			boolean("regex", "Treat query as a Go RE2 regular expression instead of ranked terms (default false)"),
			num("limit", "Maximum files to return (default 10, max 100)"),
		), handleSearch},
		{tool("get_task_context",
			"Best first call for a new task. Finds relevant code using ranked search + 1-hop import graph expansion and packs it into a token budget using full files, symbol-boundary excerpts, and signature outlines.",
			str("task", "What you are trying to do, e.g. 'add retry to the HTTP client'", false),
			str("file_path", "Optional file the task centers on; it and its imports/importers are prioritized", false),
			str("scope", "Optional directory to restrict context candidates to", false),
			boolean("exclude_tests", "Exclude test files from packed context (default false)"),
			num("max_tokens", "Token budget for the returned code (default 8000, max 100000)"),
			num("max_files", "Maximum files to include (default 12)"),
		), handleGetTaskContext},
		{tool("get_related_files",
			"Files connected to a file through local imports: what it depends on and what uses it.",
			str("file_path", "File to start from", true),
			num("depth", "How many import hops to follow (default 2, max 8)"),
			str("direction", "both (default), dependencies, or dependents", false),
		), handleGetRelated},
		{tool("get_project_graph",
			"Overview of indexed files grouped by directory, with language, symbol counts, and local import counts.",
			num("limit", "Maximum files to list (default 100)"),
			str("scope", "Directory to restrict the overview to", false),
		), handleGetProjectGraph},
		{tool("index_project",
			"Force a rescan of the project or one directory and report what changed. Normally unnecessary: queries refresh the index automatically.",
			str("path", "Directory inside the project to rescan (default: whole project)", false),
		), handleIndexProject},
		{tool("get_file_context",
			"Structure of one file: imports, exports, local dependencies, files that use it, symbols with signatures and line ranges, doc comments, and recent commits.",
			str("file_path", "File to describe", true),
			str("context_type", "all (default), imports, exports, or dependencies", false),
		), handleGetFileContext},

		// Sessions
		{tool("create_session", "Start a persistent conversation session for this project. Sessions survive server restarts.",
			str("project_id", "Project identifier (defaults to the project path)", false),
		), handleCreateSession},
		{tool("get_session", "Show a session's metadata and its latest message.",
			str("session_id", "Session ID", true),
		), handleGetSession},
		{tool("list_sessions", "List sessions, most recently updated first, with a preview of each last message.",
			num("limit", "Maximum sessions to list (default 20)"),
		), handleListSessions},
		{tool("add_message", "Append a message (up to 256 KiB) to a session. It is written to disk before the call returns.",
			str("session_id", "Session ID", true),
			str("role", "user or assistant", true),
			str("content", "Message text", true),
		), handleAddMessage},
		{tool("get_conversation_history", "Read the messages stored in a session.",
			str("session_id", "Session ID", true),
			num("limit", "Only return the most recent N messages"),
		), handleGetConversationHistory},

		// Tokens
		{tool("estimate_tokens", "Estimate the token count of text (about 4 characters per token).",
			str("text", "Text to measure", true),
		), handleEstimateTokens},
		{tool("optimize_context", "Shrink text: drop decorative comments and extra blank lines, then cut it to a token budget.",
			str("text", "Text to optimize", true),
			num("max_tokens", "Token budget (default 32000)"),
			str("level", "low, medium (default), or high (high also removes ordinary comments)", false),
		), handleOptimizeContext},
		{tool("get_token_stats", "Size of the indexed code in tokens, by language, with the largest files and index status."), handleGetTokenStats},

		// Monorepo
		{tool("detect_monorepo", "Detect sub-projects (go.mod, package.json, Cargo.toml, pyproject.toml, ...) and the monorepo tool in use.",
			str("path", "Directory to inspect (default: project root)", false),
		), handleDetectMonorepo},
		{tool("get_project_info", "Describe one sub-project: type, language, and workspaces.",
			str("path", "Sub-project directory", true),
		), handleGetProjectInfo},

		// Analysis
		{tool("analyze_code", "Static analysis of one file: purpose and complexity summary, security & quality issues (secrets, SQL/command injection, insecure TLS, weak crypto, swallowed errors, unclosed resources, deep nesting), cyclomatic complexity, duplicates, and refactoring hints.",
			str("file_path", "File to analyze", true),
			boolean("include_patterns", "Include issue detection (default true)"),
			boolean("include_summary", "Include the summary (default true)"),
		), handleAnalyzeCode},
		{tool("semantic_search", "Concept-expanded lexical search: expands a topic such as 'authentication', 'database', 'networking', 'serialization', or 'error handling' into related terms using a curated lexicon and ranks matching files via BM25 (zero-dependency; not vector embeddings).",
			str("query", "Concept or natural-language description", true),
			str("file_path", "Directory or file to search within", false),
			num("limit", "Maximum files to return (default 10)"),
		), handleSemanticSearch},
		{tool("get_code_summary", "Short summary of one file: language, size, purpose, detected concepts, and top-level symbol signatures.",
			str("file_path", "File to summarize", true),
		), handleGetCodeSummary},
		{tool("detect_patterns", "Pattern-based security, quality, style, and maintainability issue detection for one file.",
			str("file_path", "File to analyze", true),
			str("category", "all (default), security, quality, style, or maintainability", false),
		), handleDetectPatterns},

		// Git
		{tool("get_git_info", "Repository root, active branch, remotes, branches, and uncommitted changes."), handleGetGitInfo},
		{tool("get_commits", "Recent commits on the current branch.",
			num("limit", "Maximum commits (default 10, max 200)"),
		), handleGetCommits},
		{tool("get_file_history", "Commits that touched a file, following renames.",
			str("file_path", "File path", true),
			num("limit", "Maximum commits (default 10)"),
		), handleGetFileHistory},
		{tool("get_git_blame", "Structured git blame for a file or line range, showing commit hash, author, date, commit summary, and code.",
			str("file_path", "File path", true),
			num("start_line", "Optional 1-based start line"),
			num("end_line", "Optional 1-based end line (inclusive)"),
		), handleGetGitBlame},
		{tool("get_code_hotspots", "Identify maintenance hotspots combining git churn (commit frequency + lines changed) with file size, symbol count, and cyclomatic complexity.",
			num("days", "Lookback window in days (default 90, max 3650)"),
			num("limit", "Maximum hotspot files to return (default 15, max 50)"),
		), handleGetCodeHotspots},
		{tool("search_commits", "Find commits whose message contains text (case-insensitive, all branches).",
			str("query", "Text to look for in commit messages", true),
			num("limit", "Maximum commits (default 10)"),
		), handleSearchCommits},
		{tool("get_contributors", "Commit counts per author."), handleGetContributors},
		{tool("get_diff", "Unified diff. No arguments: the last commit. to=WORKTREE: uncommitted changes against from (default HEAD). Output is capped at 60,000 characters.",
			str("from", "Base commit or ref (default: parent of 'to')", false),
			str("to", "Target commit or ref (default HEAD), or WORKTREE for uncommitted changes", false),
			str("file_path", "Limit the diff to one file or directory", false),
		), handleGetDiff},
		{tool("get_changed_files", "Files added, modified, deleted, or renamed by a commit (merges are compared with their first parent).",
			str("commit_hash", "Commit hash or ref such as HEAD~1", true),
		), handleGetChangedFiles},

		// Cross-project history
		{tool("list_projects", "Projects this server has indexed or held sessions for, across all projects on this machine.",
			num("limit", "Maximum projects (default 10)"),
		), handleListProjects},
		{tool("search_projects", "Search project history by name, path, language, or recent-work note.",
			str("query", "Search text", true),
		), handleSearchProjects},
		{tool("register_project", "Record the current project in the shared history with an optional note about recent work.",
			str("path", "Project directory (default: project root)", false),
			str("language", "Primary language (detected when omitted)", false),
			str("last_work", "Short note about what was done, shown in list_projects", false),
		), handleRegisterProject},
		{tool("get_project_activity", "Sessions, indexing, and recent-work notes for a project.",
			str("path", "Project directory (default: project root)", false),
		), handleGetProjectActivity},

		// Autonomous AI harness lifecycle
		{tool("sync_after_edit",
			"Autonomous post-edit lifecycle tool. Call automatically after modifying files to incrementally re-index changes, rebuild the import graph, check security/quality regressions, identify affected tests, and persist project memory without user intervention.",
			str("files", "Optional comma-separated list of modified/created/deleted file paths (auto-detected if omitted)", false),
			str("summary", "Short summary of the change completed by the AI assistant for persistent memory", false),
			boolean("record_memory", "Persist summary and verification outcome into autonomous project memory (default true)"),
			boolean("run_checks", "Run security and affected-test checks on touched files (default true)"),
		), handleSyncAfterEdit},
		{tool("get_harness_brief",
			"Zero-input autonomous startup brief for AI coding harnesses: returns live architecture skeleton, recent AI session memory, git status, and index health in one call.",
			num("max_tokens", "Token budget for the brief (default 2500, max 12000)"),
		), handleGetHarnessBrief},
	}
}
