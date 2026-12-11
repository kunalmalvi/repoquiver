# API & Protocol Reference

RepoQuiver implements **MCP JSON-RPC 2.0 (`2024-11-05`)** over **stdio** and **Streamable HTTP (`POST /mcp`)**, exposing **40 tools**, **5 live resources**, and **3 autonomous workflow prompts**, plus machine-readable discovery endpoints (`/llms.txt`, `/.well-known/mcp.json`) and a REST API powering the web workbench.

---

## Protocol Conventions & Guardrails

- **Path Confinement**: File and directory arguments may be relative to the project root or absolute, provided they resolve inside the project root. Any path escaping the workspace root is rejected with a tool error.
- **Automatic Index Freshness**: Live filesystem auto-watching (`--watch=true` in Go; always-on in Node) incrementally updates the symbol index and import graph on disk edits. As a secondary safeguard, query tools also rescan modified files whenever staleness exceeds `--refresh-interval` (default `2s`).
- **Output Capping**: Oversized diffs (`get_diff`) and responses are capped cleanly (60,000 characters for diffs) with actionable hints to narrow scope.
- **Error Semantics**: Application and validation errors return structured MCP tool results with `isError: true` rather than crashing the server.

### JSON-RPC 2.0 Wire Example (`POST /mcp` or Stdio)

```json
// Request
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "sync_after_edit",
    "arguments": {
      "files": "server/engine.ts",
      "summary": "Added offline PostToolUse hook generation"
    }
  }
}

// Response
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "content": [{ "type": "text", "text": "# Post-Edit Auto-Sync Complete ..." }],
    "isError": false
  }
}
```

---

## Tool Catalog (40 Tools)

- [Autonomous AI Harness Lifecycle (2)](#1-autonomous-ai-harness-lifecycle-2)
- [Architecture & Symbol Navigation (5)](#2-architecture--symbol-navigation-5)
- [Search & Context Packing (6)](#3-search--context-packing-6)
- [Static Analysis & Concept Search (4)](#4-static-analysis--concept-search-4)
- [Git Intelligence (9)](#5-git-intelligence-9)
- [Sessions & Persistent Memory (5)](#6-sessions--persistent-memory-5)
- [Token Estimation & Optimization (3)](#7-token-estimation--optimization-3)
- [Monorepo Detection (2)](#8-monorepo-detection-2)
- [Cross-Project History (4)](#9-cross-project-history-4)
- [MCP Resources (5)](#mcp-resources-5)
- [MCP Prompts (3)](#mcp-prompts-3)
- [Discovery & Workbench HTTP API](#discovery--workbench-http-api)

---

### 1. Autonomous AI Harness Lifecycle (2)

#### `get_harness_brief`
Zero-input autonomous startup brief returning the PageRank architectural skeleton, recent AI session memory, active git branch/worktree state, and index health in one response.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `max_tokens` | number | No | `2500` | Token budget (`500`–`12000`) |

#### `sync_after_edit`
Mandatory post-edit lifecycle tool. Re-indexes modified/created/deleted files, rebuilds the local import graph, checks touched files for security/quality regressions and circular import cycles, identifies affected tests, and records a summary in persistent project memory.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `files` | string | No | auto-detected | Comma-separated relative or absolute file paths |
| `summary` | string | No | auto-generated | Concise description of completed edits for project memory |
| `record_memory` | boolean | No | `true` | Persist summary and check counts into project sessions/history |
| `run_checks` | boolean | No | `true` | Execute security/quality checks, cycle detection, and affected-test discovery |

---

### 2. Architecture & Symbol Navigation (5)

#### `get_repo_map`
Token-budgeted architectural skeleton ranked by PageRank centrality over the local import graph, listing top files and public symbol signatures.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `scope` | string | No | whole project | Restrict map to a subdirectory |
| `max_tokens` | number | No | `3000` | Token budget (`500`–`30000`) |
| `max_files` | number | No | `40` | Maximum files (`1`–`150`) |
| `focus_files` | string | No | — | Comma-separated paths to bias PageRank personalization |

#### `find_symbol`
Locate symbol definitions across all 16 languages with signatures, line ranges, doc comments, and optional source bodies.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `query` | string | **Yes** | — | Name, partial name, or qualified name (`Store.Save`, `Parser::parse`) |
| `kind` | string | No | — | `function`, `method`, `type`, `struct`, `class`, `interface`, `enum`, `trait`, `constant` |
| `scope` | string | No | whole project | Restrict search to directory or file |
| `language` | string | No | — | Language filter (`go`, `ts`, `js`, `py`, `rs`, `java`, `cpp`, etc.) |
| `exported_only` | boolean | No | `false` | Return only exported/public symbols |
| `include_body` | boolean | No | `false` | Include full source body of matched symbols |
| `limit` | number | No | `20` | Maximum results (`1`–`100`) |

#### `find_references`
Word-boundary reference and call-site finder skipping comments and string literals, tagging each match with its enclosing caller symbol and separating test usages.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `symbol` | string | **Yes** | — | Symbol or qualified name (`Save`, `Store.Save`) |
| `file_path` | string | No | — | Defining file path (prioritizes importing modules) |
| `scope` | string | No | whole project | Restrict search directory |
| `include_tests` | boolean | No | `true` | Include references in test files |
| `limit` | number | No | `60` | Maximum non-test references (`1`–`300`) |

#### `analyze_impact`
Pre-edit blast-radius analysis combining direct and transitive dependents, symbol callers, affected test files, git co-change coupling, and risk classification (`LOW`, `MEDIUM`, `HIGH`).

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | Target file to inspect |
| `symbol` | string | No | — | Specific symbol within `file_path` for caller tracing |
| `depth` | number | No | `3` | Maximum transitive hops (`1`–`6`) |

#### `review_changes`
One-shot code review for uncommitted worktree changes or a commit/branch range: changed hunks, modified symbols, external callers, affected tests, and static analysis findings.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `from` | string | No | `HEAD` (for `WORKTREE`) or parent of `to` | Base git ref |
| `to` | string | No | `WORKTREE` | Target ref or `WORKTREE` |
| `include_analysis` | boolean | No | `true` | Run static security & maintainability checks on changed files |

---

### 3. Search & Context Packing (6)

#### `get_task_context`
Ranks relevant files via BM25 + 1-hop import expansion and packs them into `max_tokens` using full files, symbol-boundary excerpts, and signature outlines. Requires `task`, `file_path`, or both.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `task` | string | Conditional | — | Natural-language description of the engineering task |
| `file_path` | string | Conditional | — | Anchor file (prioritized along with its imports/importers) |
| `scope` | string | No | whole project | Restrict candidate directory |
| `exclude_tests` | boolean | No | `false` | Exclude test files |
| `max_tokens` | number | No | `8000` | Token budget (`500`–`100000`) |
| `max_files` | number | No | `12` | Maximum included files (`1`–`50`) |

#### `search_codebase`
Ranked BM25 search over paths, symbols, and file contents with glob, regex, language, and exclusion support.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `query` | string | **Yes** | — | Identifiers, phrases, glob (`*.test.ts`), or regex |
| `scope` | string | No | whole project | Subdirectory or file scope |
| `language` | string | No | — | Language filter |
| `exclude` | string | No | — | Comma-separated path substrings or globs to skip |
| `regex` | boolean | No | `false` | Interpret `query` as a regular expression |
| `limit` | number | No | `10` | Maximum files (`1`–`100`) |

#### `get_related_files`
Walks local import graph dependencies and/or dependents from a file.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | Starting file |
| `depth` | number | No | `2` | Traversal hops (`1`–`8`) |
| `direction` | string | No | `both` | `both`, `dependencies`, or `dependents` |

#### `get_project_graph`
Directory-grouped overview of indexed files with language, symbol counts, and local import counts.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `limit` | number | No | `100` | Maximum files listed |
| `scope` | string | No | whole project | Subdirectory filter |

#### `get_file_context`
Detailed structural profile of one file: imports, exports, local dependencies, importers, symbols with line ranges, doc comments, and recent git commits.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | Target file |
| `context_type` | string | No | `all` | `all`, `imports`, `exports`, or `dependencies` |

#### `index_project`
Forces an explicit project or subdirectory rescan and returns added/updated/removed/unchanged/skipped counts. Rarely required manually due to default auto-watching.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `path` | string | No | whole project | Subdirectory to rescan |

---

### 4. Static Analysis & Concept Search (4)

#### `analyze_code`
Combined static inspection: purpose summary, security & quality pattern findings, cyclomatic complexity, duplicate blocks, and refactoring hints.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | File to analyze |
| `include_patterns` | boolean | No | `true` | Include security/quality pattern checks |
| `include_summary` | boolean | No | `true` | Include purpose & concept summary |

#### `semantic_search`
Expands engineering concepts (`authentication`, `database`, `networking`, `caching`, `serialization`, `error handling`, `concurrency`, `testing`) into weighted code terms and ranks matching files.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `query` | string | **Yes** | — | Concept or natural-language query |
| `file_path` | string | No | whole project | Subdirectory or file scope |
| `limit` | number | No | `10` | Maximum files (`1`–`50`) |

#### `get_code_summary`
Compact file summary: language, size, purpose, concepts, and top-level symbol signatures.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | File to summarize |

#### `detect_patterns`
Pattern-based detector covering hardcoded secrets, SQL injection, command injection, insecure TLS, weak cryptography, swallowed errors, unclosed resources, deep nesting, long functions, and duplicates.

| Parameter | Type | Required | Default | Constraints / Description |
|-----------|------|----------|---------|---------------------------|
| `file_path` | string | **Yes** | — | File to inspect |
| `category` | string | No | `all` | `all`, `security`, `quality`, `style`, or `maintainability` |

---

### 5. Git Intelligence (9)

Requires `git` on `PATH` inside a Git repository.

| Tool | Required Params | Optional Params (Defaults) | Description |
|------|-----------------|----------------------------|-------------|
| `get_git_info` | — | — | Repository root, active branch, remotes, branches, and uncommitted changes |
| `get_commits` | — | `limit` (`10`, max `200`) | Recent commits on active branch |
| `get_file_history` | `file_path` | `limit` (`10`, max `200`) | Commits touching a file, following renames |
| `get_git_blame` | `file_path` | `start_line` (`1`), `end_line` (EOF / capped 400 lines) | Structured line-by-line blame with hash, author, date, commit summary, and code |
| `get_code_hotspots` | — | `days` (`90`, max `3650`), `limit` (`15`, max `50`) | Maintenance hotspots ranked by churn × cyclomatic complexity × fan-in |
| `search_commits` | `query` | `limit` (`10`, max `200`) | Case-insensitive commit message search across all branches |
| `get_contributors` | — | — | Commit counts grouped by author |
| `get_diff` | — | `from`, `to` (`HEAD` or `WORKTREE`), `file_path` | Unified diff capped at 60,000 characters |
| `get_changed_files` | `commit_hash` | — | Files added, modified, deleted, or renamed in a commit |

---

### 6. Sessions & Persistent Memory (5)

Stored under `<project>/.repoquiver/` and preserved across restarts.

| Tool | Required Params | Optional Params (Defaults) | Description |
|------|-----------------|----------------------------|-------------|
| `create_session` | — | `project_id` (project root) | Create a persistent session and return its ID |
| `get_session` | `session_id` | — | Retrieve session metadata and latest message |
| `list_sessions` | — | `limit` (`20`) | List sessions sorted by last update with message previews |
| `add_message` | `session_id`, `role` (`user`\|`assistant`), `content` | — | Append a message (up to 256 KiB) and flush to disk |
| `get_conversation_history` | `session_id` | `limit` (all) | Read stored conversation messages |

---

### 7. Token Estimation & Optimization (3)

| Tool | Required Params | Optional Params (Defaults) | Description |
|------|-----------------|----------------------------|-------------|
| `estimate_tokens` | `text` | — | Fast approximate token heuristic (~4 chars/token; not model-specific BPE) |
| `optimize_context` | `text` | `max_tokens` (`32000`), `level` (`low`\|`medium`\|`high`, default `medium`) | Strip decorative comments/blank lines and trim cleanly to an approximate token budget |
| `get_token_stats` | — | — | Indexed file count, total size, approximate tokens by language, largest files, persistence status (including explicit `DEGRADED (memory-only)` disclosure) |

---

### 8. Monorepo Detection (2)

| Tool | Required Params | Optional Params (Defaults) | Description |
|------|-----------------|----------------------------|-------------|
| `detect_monorepo` | — | `path` (project root) | Detect sub-projects (`go.mod`, `package.json`, `Cargo.toml`, `pyproject.toml`, etc.) and workspace tooling |
| `get_project_info` | `path` | — | Inspect one sub-project's type, language, and configured workspaces |

---

### 9. Cross-Project History (4)

Stored in `HISTORY_DIR` across repositories on the machine.

| Tool | Required Params | Optional Params (Defaults) | Description |
|------|-----------------|----------------------------|-------------|
| `list_projects` | — | `limit` (`10`) | Recent indexed or session-tracked projects |
| `search_projects` | `query` | — | Search history by name, path, language, or recent work note |
| `register_project` | — | `path` (project root), `language` (auto), `last_work` | Record or update a project's recent work summary |
| `get_project_activity` | — | `path` (project root) | Sessions, indexing timestamps, and work notes for a project |

---

## MCP Resources (5)

All 5 live MCP resources are implemented natively in the **authoritative Go core** (`internal/mcp`) and delegated automatically by the optional thin workbench client:

| URI | MIME Type | Runtimes | Purpose |
|-----|-----------|----------|---------|
| `repoquiver://brief` | `text/markdown` | Go core & Thin client | Zero-input autonomous startup brief (PageRank map, AI memory, git status, storage health) |
| `repoquiver://repo-map` | `text/plain` | Go core & Thin client | Token-budgeted architectural skeleton ranked by centrality |
| `repoquiver://audit` | `application/json` | Go core & Thin client | Full JSON heuristic findings (secrets redacted), complexity hotspots, circular import cycles, orphan files |
| `repoquiver://sync-history` | `application/json` | Go core & Thin client | Recent auto-watch and `sync_after_edit` verification events |
| `repoquiver://git-status` | `text/plain` | Go core & Thin client | Active git branch, remotes, and uncommitted working tree files |

---

## MCP Prompts (3)

All 3 autonomous workflow prompts are served natively via `prompts/list` and `prompts/get` in the **authoritative Go core** (`internal/mcp`) and delegated by the optional thin workbench client:

| Name | Arguments | Purpose |
|------|-----------|---------|
| `autonomous-start` | `task` (required) | Injects the live repository brief and autonomous operating instructions for a new task |
| `safe-change-workflow` | `file_path` (required), `symbol` (optional) | Runs pre-edit impact analysis followed by mandatory post-edit `sync_after_edit` |
| `post-edit-sync` | `summary` (required) | Runs immediate post-edit graph refresh, heuristic regression/cycle checks, and memory persistence |

---

## Discovery & Optional Workbench HTTP API

Served by `server.ts` (default `http://localhost:3000`; bridges to Go core when `repoquiver` binary is available):

| Method & Path | Purpose |
|---------------|---------|
| `POST /mcp` | Streamable HTTP MCP JSON-RPC 2.0 endpoint (single and batch requests) |
| `GET /mcp` | Human- and machine-readable HTTP MCP endpoint summary |
| `GET /.well-known/mcp.json` | Standard MCP discovery manifest (transports, CLI auto-install commands, capabilities) |
| `GET /llms.txt` | Machine-readable AI agent self-install and operating specification |
| `GET /api/health` | Readiness, active workspace, engine mode (`go-mcp` / `native-engine`), `engineModeLabel`, version (`1.4.0`), tool/resource/prompt counts (`40/5/3`), auto-watch status |
| `GET /api/tools` | JSON Schema catalog of all 40 MCP tools |
| `POST /api/tools/:name` | Execute any tool (`{ "arguments": { ... } }`) |
| `GET /api/file?path=...` | Read a workspace-confined, non-secret source file with extracted symbols and dependency edges |
| `GET /api/audit` | Full repository audit (redacted heuristic findings, complexity hotspots, import cycles, orphan modules) |
| `GET /api/harness?transport=...` | Harness detection status, generated configs/rules/hooks, CLI init command, AI self-install prompt, sync journal |
| `POST /api/harness/install` | Non-destructively install one harness (`claude`, `cursor`, `windsurf`, `vscode`, `universal`) |
| `POST /api/harness/install-auto` | Auto-detect and install (`mode: "auto"`) or install all 5 harnesses (`mode: "all"`) |
| `POST /api/harness/sync` | Post-edit sync webhook (used by HTTP `PostToolUse` hooks or CI scripts) |
| `GET /api/workspaces` | List local and cloned workspaces |
| `POST /api/workspaces/switch` | Switch active workspace directory |
| `POST /api/workspaces/clone` | SSRF-hardened shallow clone of a public `https://` Git repository for live inspection |
