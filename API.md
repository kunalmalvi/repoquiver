# Tools, resources and prompts

RepoQuiver speaks MCP (JSON-RPC 2.0) over stdio. It offers 40 tools, 5 resources and 3 prompts. `repoquiver --list-tools` prints the tool names.

## Conventions

- File and directory arguments may be relative to the project or absolute, and must resolve inside it.
- Queries see current files: the server watches the project, and also rescans when the index is older than `--refresh-interval` (default 2 s).
- Numbers outside their range are clamped.
- A response is cut at 100,000 characters, a diff at 60,000.
- Errors come back as tool results with `isError: true`.

In the tables, **bold** parameters are required.

## Orientation and navigation

| Tool | Parameters (default, range) | Result |
|---|---|---|
| `get_harness_brief` | `max_tokens` (2500, 500–12000) | Architecture skeleton, recent session memory, git state and index health |
| `get_repo_map` | `scope`, `max_tokens` (3000, 300–30000), `max_files` (40, 1–150), `focus_files` | Files ranked by PageRank over the import graph, with public signatures |
| `get_project_graph` | `scope`, `limit` (100) | Indexed files by directory, with symbol and import counts |
| `get_file_context` | **`file_path`**, `context_type` (`all`, `imports`, `exports`, `dependencies`) | One file's imports, exports, dependencies, users, symbols and recent commits |
| `get_related_files` | **`file_path`**, `depth` (2, 1–8), `direction` (`both`, `dependencies`, `dependents`) | Files connected through imports |
| `find_symbol` | **`query`**, `kind`, `scope`, `language`, `exported_only`, `include_body`, `limit` (20, 1–100) | Definitions with signatures and line ranges. `query` may be qualified, such as `Store.Save` |
| `find_references` | **`symbol`**, `file_path`, `scope`, `include_tests` (true), `limit` (60, 1–300) | Usages, outside comments and strings, with the enclosing symbol |
| `analyze_impact` | **`file_path`**, `symbol`, `depth` (3, 1–6) | Dependents, callers, affected tests, files that change together, and a risk level |
| `index_project` | `path` | Rescans and reports what changed |

With [type-aware references](docs/type-aware-references.md) on, `find_references` and `analyze_impact` (with `symbol`) use language servers. The output names the servers used and lists other name matches separately. When more than 8 definitions share a name, pass `file_path` or `Type.name`.

## Search, context and analysis

| Tool | Parameters (default, range) | Result |
|---|---|---|
| `get_task_context` | `task` and/or `file_path`, `scope`, `exclude_tests`, `max_tokens` (8000, 500–100000), `max_files` (12, 1–50) | Relevant code within a token budget: whole files, excerpts and outlines |
| `search_codebase` | **`query`**, `scope`, `language`, `exclude`, `regex`, `limit` (10, 1–100) | BM25-ranked matches in paths, symbols and contents; globs and RE2-style regular expressions |
| `semantic_search` | **`query`**, `file_path`, `limit` (10, 1–50) | Matches for a topic expanded with related words. No embeddings |
| `analyze_code` | **`file_path`**, `include_patterns`, `include_summary` | Summary, pattern findings, complexity, duplicates |
| `detect_patterns` | **`file_path`**, `category` (`all`, `security`, `quality`, `style`, `maintainability`) | Heuristic findings; secret values are redacted |
| `get_code_summary` | **`file_path`** | Purpose and top-level signatures |

## Changes

| Tool | Parameters (default) | Result |
|---|---|---|
| `review_changes` | `from`, `to` (`WORKTREE`), `include_analysis` (true) | Changed hunks and symbols, outside callers (by name), affected tests, findings |
| `sync_after_edit` | `files` (detected), `summary`, `record_memory` (true), `run_checks` (true) | Re-indexes, checks changed files and import cycles, lists tests to run, records memory |

## Git

These need `git` and a git repository.

| Tool | Parameters (default, range) |
|---|---|
| `get_git_info` | |
| `get_commits` | `limit` (10, 1–200) |
| `get_file_history` | **`file_path`**, `limit` (10, 1–200). Follows renames |
| `get_git_blame` | **`file_path`**, `start_line`, `end_line` (lines 1–200; at most 400) |
| `get_code_hotspots` | `days` (90, 1–3650), `limit` (15, 1–50) |
| `search_commits` | **`query`**, `limit` (10, 1–200) |
| `get_contributors` | |
| `get_diff` | `from`, `to` (`HEAD`, or `WORKTREE` for uncommitted changes), `file_path` |
| `get_changed_files` | **`commit_hash`** |

## Sessions

Stored in `.repoquiver/sessions` and kept across restarts. A session holds up to 64 MiB; a message past that is refused. When the directory cannot be written, sessions are kept in memory and the tools say so.

| Tool | Parameters (default) |
|---|---|
| `create_session` | `project_id` |
| `get_session` | **`session_id`** |
| `list_sessions` | `limit` (20) |
| `add_message` | **`session_id`**, **`role`** (`user`, `assistant`), **`content`** (up to 256 KiB) |
| `get_conversation_history` | **`session_id`**, `limit` (all) |

## Tokens

Counts are estimates fitted to common tokenizers, within about 5% on average for source code.

| Tool | Parameters (default) |
|---|---|
| `estimate_tokens` | **`text`** |
| `optimize_context` | **`text`**, `max_tokens` (32000), `level` (`low`, `medium`, `high`) |
| `get_token_stats` | |

## Monorepos and project history

| Tool | Parameters (default) |
|---|---|
| `detect_monorepo` | `path` |
| `get_project_info` | **`path`** |
| `list_projects` | `limit` (10) |
| `search_projects` | **`query`** |
| `register_project` | `path`, `language`, `last_work` |
| `get_project_activity` | `path` |

## Resources

| URI | Type | Contents |
|---|---|---|
| `repoquiver://brief` | `text/markdown` | As `get_harness_brief` |
| `repoquiver://repo-map` | `text/plain` | Repository map |
| `repoquiver://audit` | `application/json` | Findings, complexity, import cycles, storage state |
| `repoquiver://sync-history` | `application/json` | Recent `sync_after_edit` runs |
| `repoquiver://git-status` | `application/json` | Branch and uncommitted files |

## Prompts

| Name | Arguments | Purpose |
|---|---|---|
| `autonomous-start` | `task` | Orient in the repository before starting |
| `safe-change-workflow` | **`file_path`**, `symbol` | Check impact before a change and sync after it |
| `post-edit-sync` | `files`, `summary` | Sync after edits |

## Command line

```text
repoquiver [serve] [--project DIR] [--config FILE] [--watch=BOOL] [--refresh-interval D] [--lsp] [--verbose]
repoquiver init      [--project DIR] [--harness NAME] [--lsp] [--dry-run] [--json]
repoquiver uninstall [--project DIR] [--harness NAME] [--dry-run] [--json]
repoquiver sync      [--project DIR] [--files a,b] [--summary TEXT]
repoquiver doctor    [--project DIR] [--json]
repoquiver --version | --list-tools
```

While a server holds the index, `sync` does not index the project again: it checks the touched files against the index the server last saved.
