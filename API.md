# API Reference

RepoQuiver exposes **40 MCP tools**, **5 live MCP resources**, and **3 autonomous workflow prompts** over MCP JSON-RPC 2.0 (both **stdio** and **Streamable HTTP `POST /mcp`**), plus a REST API powering the live web workbench.

Paths passed to tools may be relative to the project root or absolute, as long as they stay inside the project directory. Paths outside the project root are rejected.

**Freshness**: Live filesystem watching (`--watch=true` in Go and always-on in Node) automatically updates the index as files change on disk. As a second safety net, search and graph tools also rescan files whose modification time or size changed whenever the index is older than `--refresh-interval` (default `2s`). You never need to call `index_project` manually after edits.

## Contents

- [Autonomous AI Harness Lifecycle](#autonomous-ai-harness-lifecycle): `get_harness_brief`, `sync_after_edit`
- [Architecture & Navigation](#architecture--navigation): `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes`
- [Search & Context Packing](#search--context-packing): `get_task_context`, `search_codebase`, `get_related_files`, `get_project_graph`, `get_file_context`, `index_project`
- [Analysis](#analysis): `analyze_code`, `semantic_search`, `get_code_summary`, `detect_patterns`
- [Git Intelligence](#git-intelligence): `get_git_info`, `get_commits`, `get_file_history`, `get_git_blame`, `get_code_hotspots`, `search_commits`, `get_contributors`, `get_diff`, `get_changed_files`
- [Sessions & Memory](#sessions--memory): `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history`
- [Tokens](#tokens): `estimate_tokens`, `optimize_context`, `get_token_stats`
- [Monorepo](#monorepo): `detect_monorepo`, `get_project_info`
- [Cross-Project History](#cross-project-history): `list_projects`, `search_projects`, `register_project`, `get_project_activity`
- [MCP Resources](#mcp-resources): `repoquiver://brief`, `repoquiver://repo-map`, `repoquiver://audit`, `repoquiver://sync-history`, `repoquiver://git-status`
- [MCP Prompts](#mcp-prompts): `autonomous-start`, `safe-change-workflow`, `post-edit-sync`
- [HTTP MCP & Workbench REST API](#http-mcp--workbench-rest-api)

---

## Autonomous AI Harness Lifecycle

### `get_harness_brief`

Zero-input autonomous startup brief for AI coding harnesses. Returns a live PageRank architecture skeleton, recent autonomous AI session memory, active git branch/worktree state, and repository health summary in one call.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `max_tokens` | number | `2500` | Token budget for the brief (max `12000`) |

### `sync_after_edit`

Autonomous post-edit lifecycle tool. AI assistants call this automatically immediately after creating, editing, or deleting code files. It incrementally re-indexes touched files, rebuilds the local import graph, checks for newly introduced security/quality findings and circular import cycles, lists affected test files to run, and persists a work summary into autonomous project memory for future sessions.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `files` | string | auto-detected | Optional comma-separated list of modified, created, or deleted file paths |
| `summary` | string | — | Short summary of the completed change to save in persistent project memory |
| `record_memory` | boolean | `true` | Persist the summary and verification outcome into autonomous project memory |
| `run_checks` | boolean | `true` | Run security/quality regression checks, import-cycle checks, and affected-test discovery |

---

## Architecture & Navigation

### `get_repo_map`

Builds an architectural skeleton of the repository ranked by PageRank centrality over the local import graph, showing the most connected files and their public symbol signatures within a token budget.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `scope` | string | whole project | Optional directory to restrict the map to |
| `max_tokens` | number | `3000` | Token budget for the map (max `30000`) |
| `max_files` | number | `40` | Maximum files to include (max `150`) |
| `focus_files` | string | — | Optional comma-separated file paths to bias PageRank personalization toward |

### `find_symbol`

Finds symbol definitions (functions, methods, structs, classes, interfaces, types, enums, traits, constants) across all 16 indexed languages with signatures, line ranges, doc comments, and optional source bodies.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `query` | string | required | Symbol name, partial name, or qualified name such as `Store.Save` or `Parser::parse` |
| `kind` | string | — | Optional filter: `function`, `method`, `type`, `struct`, `class`, `interface`, `enum`, `trait`, `constant` |
| `scope` | string | whole project | Optional directory or file to search within |
| `language` | string | — | Optional language filter (e.g. `go`, `ts`, `js`, `py`, `rs`, `java`, `cpp`) |
| `exported_only` | boolean | `false` | Only return exported/public symbols |
| `include_body` | boolean | `false` | Include the full source body of matched symbols |
| `limit` | number | `20` | Maximum symbols to return (max `100`) |

### `find_references`

Finds word-boundary references and call sites of a symbol across the indexed codebase, skipping comments and string literals, and tagging each hit with its enclosing caller symbol.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `symbol` | string | required | Symbol name or qualified name (e.g. `Save` or `Store.Save`) |
| `file_path` | string | — | Optional defining file path to prioritize files that import it |
| `scope` | string | whole project | Optional directory to restrict the search to |
| `include_tests` | boolean | `true` | Include references inside test files (grouped separately) |
| `limit` | number | `60` | Maximum non-test references to return (max `300`) |

### `analyze_impact`

Computes the blast radius before modifying a file or symbol: direct and transitive dependents, symbol callers, affected test files, git co-change coupling, and an overall risk level (`LOW`, `MEDIUM`, `HIGH`).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | Target file to analyze |
| `symbol` | string | — | Optional symbol inside `file_path` to trace exact callers |
| `depth` | number | `3` | Maximum transitive dependent hops (max `6`) |

### `review_changes`

One-shot change review of uncommitted worktree edits or a git ref range: changed hunks, modified symbols, external callers, affected test files, and optional static security/quality findings.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `from` | string | `HEAD` (for `WORKTREE`) or parent of `to` | Base git ref |
| `to` | string | `WORKTREE` | Target ref (`WORKTREE` for uncommitted changes, or a commit/branch) |
| `include_analysis` | boolean | `true` | Run static security and maintainability checks on changed files |

---

## Search & Context Packing

### `get_task_context`

Primary context packer for any engineering task. Finds relevant files using ranked search plus 1-hop import graph expansion, then packs them into a token budget using full source, symbol-boundary excerpts, and signature outlines.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `task` | string | — | Description of the task (e.g. `"add retry logic to the HTTP client"`) |
| `file_path` | string | — | Anchor file; it and its local imports/importers are prioritized |
| `scope` | string | whole project | Optional directory to restrict context candidates to |
| `exclude_tests` | boolean | `false` | Exclude test files from packed context |
| `max_tokens` | number | `8000` | Token budget for the returned code (max `100000`) |
| `max_files` | number | `12` | Maximum files to include |

At least one of `task` or `file_path` is required.

### `search_codebase`

Ranked BM25 search over file paths, symbol definitions, and file contents. Also supports glob patterns (e.g. `internal/**/*_test.go`), language/exclude filters, and regular expressions (`regex=true`).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `query` | string | required | Identifier, words, glob pattern, or regular expression (when `regex=true`) |
| `scope` | string | whole project | Directory or file to search within |
| `language` | string | — | Optional language filter (e.g. `go`, `ts`, `js`, `py`, `rs`, `java`, `cpp`) |
| `exclude` | string | — | Optional comma-separated path substrings or globs to exclude (e.g. `*_test.go,vendor`) |
| `regex` | boolean | `false` | Treat `query` as a regular expression instead of ranked search terms |
| `limit` | number | `10` | Maximum files to return (max `100`) |

### `get_related_files`

Walks the local import graph from a file and returns its dependencies and dependents up to `depth` hops.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | Starting file |
| `depth` | number | `2` | Import hops to follow (max `8`) |
| `direction` | string | `both` | `both`, `dependencies`, or `dependents` |

### `get_project_graph`

Lists indexed files grouped by directory with language, symbol count, and local import count.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `limit` | number | `100` | Maximum files to list |
| `scope` | string | whole project | Directory to restrict the overview to |

### `get_file_context`

Describes one file's structure: imports, exports, local dependencies, files that import it, symbols with signatures, line ranges, doc comments, and recent commits.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File to describe |
| `context_type` | string | `all` | `all`, `imports`, `exports`, or `dependencies` |

### `index_project`

Forces a rescan of the project (or a subdirectory) and reports added, updated, removed, unchanged, and skipped file counts. Rarely needed manually because live auto-watch and query rescans keep the index current automatically.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | string | whole project | Directory inside the project to rescan |

---

## Analysis

### `analyze_code`

Static analysis of one file: purpose and complexity summary, security/quality/maintainability issue detection, cyclomatic complexity, duplicate blocks, and refactoring hints.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File to analyze |
| `include_patterns` | boolean | `true` | Include issue detection |
| `include_summary` | boolean | `true` | Include the purpose & structure summary |

### `semantic_search`

Concept search that expands natural-language topics (such as `authentication`, `database`, `networking`, `caching`, `serialization`, `error handling`, `concurrency`, `testing`) into related code identifiers and ranks matching files.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `query` | string | required | Concept or natural-language description |
| `file_path` | string | whole project | Directory or file to search within |
| `limit` | number | `10` | Maximum files to return |

### `get_code_summary`

Short summary of one file: language, size, purpose, detected concepts, and top-level symbol signatures.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File to summarize |

### `detect_patterns`

Pattern-based static detector for security, quality, style, and maintainability issues, including hardcoded secrets, SQL injection, command injection, insecure TLS, weak crypto, swallowed errors, unclosed resources, deep nesting, long functions, and duplicate blocks.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File to analyze |
| `category` | string | `all` | `all`, `security`, `quality`, `style`, or `maintainability` |

---

## Git Intelligence

All git tools require `git` on `PATH` and the project directory to be inside a git repository.

### `get_git_info`

Returns the repository root, active branch, remotes, branches, and uncommitted working tree changes. Takes no parameters.

### `get_commits`

Lists recent commits on the current branch with hash, author, timestamp, and subject.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `limit` | number | `10` | Maximum commits to return (max `200`) |

### `get_file_history`

Lists commits that touched a file, following renames (`git log --follow`).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File path |
| `limit` | number | `10` | Maximum commits to return |

### `get_git_blame`

Returns structured `git blame` output for a file or line range, showing commit hash, author, date, commit summary, and source line.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `file_path` | string | required | File path |
| `start_line` | number | `1` | Optional 1-based start line |
| `end_line` | number | end of file | Optional 1-based end line (inclusive) |

### `get_code_hotspots`

Identifies maintenance hotspots by combining git churn (commit frequency and lines changed over the lookback window) with file size, symbol count, and cyclomatic complexity.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `days` | number | `90` | Lookback window in days (max `3650`) |
| `limit` | number | `15` | Maximum hotspot files to return (max `50`) |

### `search_commits`

Finds commits across all branches whose commit message matches `query` (case-insensitive).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `query` | string | required | Text to look for in commit messages |
| `limit` | number | `10` | Maximum commits to return |

### `get_contributors`

Lists commit counts per author across the repository. Takes no parameters.

### `get_diff`

Returns a unified diff capped at 60,000 characters. With no arguments, returns the diff of the latest commit (`HEAD`). Set `to: "WORKTREE"` to inspect uncommitted staged and unstaged changes against `from` (default `HEAD`).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `from` | string | parent of `to` (or `HEAD` when `to=WORKTREE`) | Base commit or ref |
| `to` | string | `HEAD` | Target commit/ref, or `WORKTREE` for uncommitted changes |
| `file_path` | string | whole repo | Limit the diff to one file or directory |

### `get_changed_files`

Lists files added, modified, deleted, or renamed by a commit (merges are compared against their first parent).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `commit_hash` | string | required | Commit hash or ref (e.g. `HEAD`, `HEAD~1`) |

---

## Sessions & Memory

Sessions persist under `<project>/.repoquiver/` and survive server restarts. Autonomous `sync_after_edit` memory entries are also recorded here so future AI sessions retain context automatically.

### `create_session`

Starts a new persistent session for this project and returns its ID.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `project_id` | string | project path | Optional project identifier |

### `get_session`

Returns a session's metadata and latest message.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `session_id` | string | required | Session ID |

### `list_sessions`

Lists sessions for the active project, most recently updated first, with a preview of the last message.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `limit` | number | `20` | Maximum sessions to list |

### `add_message`

Appends a message (up to 256 KiB) to a session and flushes it to disk before returning.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `session_id` | string | required | Session ID |
| `role` | string | required | `user` or `assistant` |
| `content` | string | required | Message text |

### `get_conversation_history`

Reads the messages stored in a session.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `session_id` | string | required | Session ID |
| `limit` | number | all | Return only the most recent `N` messages |

---

## Tokens

### `estimate_tokens`

Estimates the token count of arbitrary text (~4 characters per token).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `text` | string | required | Text to measure |

### `optimize_context`

Trims decorative comments and extra blank lines from text, then truncates it cleanly to fit a token budget.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `text` | string | required | Text to optimize |
| `max_tokens` | number | `32000` | Token budget |
| `level` | string | `medium` | `low`, `medium`, or `high` (`high` also strips ordinary comments) |

### `get_token_stats`

Reports total indexed files, source size, estimated tokens by language, largest files, and index persistence status. Takes no parameters.

---

## Monorepo

### `detect_monorepo`

Detects sub-projects (`go.mod`, `package.json`, `Cargo.toml`, `pyproject.toml`, `pom.xml`, etc.) and workspace tools (`pnpm`, `npm`, `yarn`, `turbo`, `nx`, `lerna`, Cargo/Go workspaces).

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | string | project root | Directory to inspect |

### `get_project_info`

Describes one sub-project: type, language, manifest, and configured workspaces.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | string | required | Sub-project directory |

---

## Cross-Project History

Stored in `HISTORY_DIR` (shared across projects on the machine).

### `list_projects`

Lists projects RepoQuiver has indexed or held sessions for.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `limit` | number | `10` | Maximum projects to list |

### `search_projects`

Searches project history by name, path, language, or recent-work note.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `query` | string | required | Search text |

### `register_project`

Records the current project in shared history with an optional summary note.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | string | project root | Project directory |
| `language` | string | auto-detected | Primary language |
| `last_work` | string | — | Short note about recent work |

### `get_project_activity`

Shows sessions, indexing metadata, and recent-work notes for a project.

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | string | project root | Project directory |

---

## MCP Resources

Read via `resources/list` and `resources/read`:

| URI | MIME Type | Runtime | Description |
|-----|-----------|---------|-------------|
| `repoquiver://brief` | `text/markdown` | Go stdio & Node HTTP/stdio | Zero-input autonomous startup brief with PageRank skeleton, recent AI memory, git branch state, and health summary |
| `repoquiver://repo-map` | `text/plain` | Go stdio & Node HTTP/stdio | Token-budgeted architectural skeleton ranked by PageRank centrality |
| `repoquiver://audit` | `application/json` | Node HTTP/stdio | Live JSON security/quality findings, complexity hotspots, circular import cycles, and unreferenced modules |
| `repoquiver://sync-history` | `application/json` | Node HTTP/stdio | Recent automatic file-watcher updates and post-edit `sync_after_edit` verification events |
| `repoquiver://git-status` | `text/plain` | Node HTTP/stdio | Active git branch, remotes, and uncommitted working tree files |

---

## MCP Prompts

Available via `prompts/list` and `prompts/get` in the Node HTTP/stdio MCP runtime:

| Prompt | Arguments | Description |
|--------|-----------|-------------|
| `autonomous-start` | `task` (required) | Loads the live repository brief and injects RepoQuiver's autonomous operating protocol for the given task |
| `safe-change-workflow` | `file_path` (required), `symbol` (optional) | Guides pre-edit `analyze_impact` checks and mandatory post-edit `sync_after_edit` verification |
| `post-edit-sync` | `summary` (required) | Triggers immediate index/graph refresh, regression/cycle verification, and persistent project memory update |

---

## HTTP MCP & Workbench REST API

When running the Node.js server (`npm run dev` or `npm start`, default port `3000`):

| Endpoint | Method | Purpose |
|----------|--------|---------|
| `/mcp` | `POST` | Streamable HTTP MCP JSON-RPC 2.0 endpoint (`initialize`, `ping`, `tools/list`, `tools/call`, `resources/list`, `resources/read`, `prompts/list`, `prompts/get`, plus JSON-RPC batch requests) |
| `/api/health` | `GET` | Runtime readiness, active workspace path, engine mode (`native-engine` or `go-mcp`), tool count (`40`), server info (`1.3.0`), auto-watch status, and workspace list |
| `/api/tools` | `GET` | Full JSON Schema catalog for all 40 MCP tools |
| `/api/tools/:name` | `POST` | Execute any MCP tool (`{ "arguments": { ... } }`) and return `{ name, text, isError, durationMs }` |
| `/api/file?path=...` | `GET` | Read a source file inside the active workspace with symbol annotations |
| `/api/audit` | `GET` | Full repository audit (security/quality findings, complexity hotspots, circular import cycles, unreferenced modules) |
| `/api/harness` | `GET` | Autonomous harness status, live auto-watch telemetry, sync journal, and generated config/rule/hook bundles (`?transport=stdio-node\|stdio-go\|http`) |
| `/api/harness/install` | `POST` | Non-destructively merge/install MCP configs, rules, and hooks for `claude`, `cursor`, `windsurf`, `vscode`, or `universal` |
| `/api/harness/sync` | `POST` | Post-edit sync webhook (used by Claude Code `PostToolUse` hooks or external scripts) |
| `/api/workspaces` | `GET` | List registered local and cloned workspaces |
| `/api/workspaces/switch` | `POST` | Switch the active indexed workspace (restricted to the workspace root and cloned repositories) |
| `/api/workspaces/clone` | `POST` | Shallow-clone a public `https://` Git repository and activate it for live analysis |
