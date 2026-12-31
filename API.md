# Tools, resources and prompts

RepoQuiver speaks MCP (JSON-RPC 2.0) over stdio. It offers 36 tools, 5 resources and 3 prompts. `repoquiver --list-tools` prints the tool names.

## Conventions

- File and directory arguments may be relative to the project or absolute, and must resolve inside it.
- Queries see current files: the server watches the project, and also rescans when the index is older than `--refresh-interval` (default 2 s).
- With `--refresh-interval off` the server scans once and then relies on the watcher. Before a query it also looks for what no file event reports: other files listed by git (`git add -f`, `git rm --cached`, `.git/info/exclude`) and changed settings that imports resolve through, such as an extended tsconfig in a hidden directory. If the watcher cannot start or cannot watch a directory, rescans stay on at 2 s. These go unnoticed until `index_project` or a restart: a change to your global git excludes file (`core.excludesFile`), and changes on file systems that report no events, such as some network shares and container mounts. With `--watch=false` as well, nothing is rescanned.
- Numbers outside their range are clamped.
- A response is cut at 100,000 characters unless the call passes `limit`, `max_files`, `max_tokens` or `end_line`: then it is as long as what was asked for. Numbers have no upper bound except where one is shown.
- Lists (`files`, `focus_files`, `exclude`) may be comma-separated text or an array of strings.
- An argument that a tool does not take, or cannot read, is named in a note at the end of the reply.
- Errors come back as tool results with `isError: true`.
- A call cancelled with `notifications/cancelled` gets no reply. Searches, reference lookups and reviews then stop early. A call that changes something runs to its end, and later calls wait for it.

In the tables, **bold** parameters are required.

## Orientation and navigation

| Tool | Parameters (default, range) | Result |
|---|---|---|
| `get_harness_brief` | `max_tokens` (2500, at least 500) | Map of the most central files (at most 20), the latest session notes, git state and index health. The budget is approximate |
| `get_repo_map` | `scope`, `max_tokens` (3000, 300–30000), `max_files` (40, 1–150), `focus_files` | Files ranked by PageRank over the import graph, with signatures, exported ones first |
| `get_project_graph` | `scope`, `limit` (100) | Indexed files by directory, with symbol and import counts |
| `get_file_context` | **`file_path`**, `context_type` (`all`, `imports`, `exports`, `dependencies`) | One file's imports, exports, dependencies, users, symbols and recent commits |
| `get_related_files` | **`file_path`**, `depth` (2, 1–8), `direction` (`both`, `dependencies`, `dependents`) | Files connected through imports |
| `find_symbol` | **`query`**, `kind`, `scope`, `language`, `exported_only`, `include_body`, `limit` (20) | Definitions with signatures and line ranges. `query` may be qualified, such as `Store.Save` |
| `find_references` | **`symbol`**, `file_path`, `scope`, `include_tests` (true), `limit` (60; bounds test usages too above 60, else they stop at 40) | Usages of a name, outside comments and strings, with the enclosing symbol. `file_path` is listed first; it does not filter. Then, when its callers lead to test files that never name it, those files |
| `analyze_impact` | **`file_path`**, `symbol`, `depth` (2), `limit` | The functions that call `symbol` (without it, the file's public and top-level symbols), then their callers, hop by hop with lines, following interface and base methods; the test files among them; a risk level from those callers, `unknown` where they cannot be told; then, apart, importers and tests with no call found, and files committed together at least twice. Counts the call sites that are confirmed (types, imports or a language server) and likely (inferred from names, marked `?` where both occur). Says what a bound cut off. Lists are shortened (40 files of callers, 200 tests) unless `limit` asks for more. Hops past the first get 5 seconds; with `limit` over 200, every caller is followed |
| `index_project` | `path` | Rescans and reports what changed |

When the index does not hold every file (a [budget](README.md#-configuration), an unreadable file, or a parse that ran out of time), replies drawn from it end with a note saying so.

With [type-aware references](docs/type-aware-references.md) on, `find_references` and `analyze_impact` (with `symbol`, for the first hop) use language servers. The output names the servers used and lists other name matches separately. When more than 8 definitions share a name, pass `file_path` or `Type.name`.

## Search, context and analysis

| Tool | Parameters (default, range) | Result |
|---|---|---|
| `get_task_context` | `task` and/or `file_path`, `scope`, `exclude_tests`, `max_tokens` (8000, at least 500), `max_files` (12) | Relevant code within a token budget: whole files, excerpts and outlines. Then up to 30 further files by name, among them the tests and shared test setup of the source shown |
| `search_codebase` | **`query`**, `scope`, `language`, `exclude`, `regex`, `limit` (10) | BM25-ranked matches in paths, symbols and contents; globs and RE2-style regular expressions |
| `semantic_search` | **`query`**, `file_path`, `limit` (10) | Matches for a topic expanded with related words. No embeddings |
| `analyze_code` | **`file_path`**, `include_patterns`, `include_summary` | Summary, cyclomatic complexity per function (estimate), pattern findings, duplicates |
| `detect_patterns` | **`file_path`**, `category` (`all`, `security`, `quality`, `style`, `maintainability`) | Heuristic findings; secret values are redacted |
| `get_code_summary` | **`file_path`** | Purpose (judged from the path), topics and symbol signatures |

## Changes

| Tool | Parameters (default) | Result |
|---|---|---|
| `review_changes` | `from`, `to` (omit `to` to include uncommitted work), `include_analysis` (true) | Changed files and symbols, outside callers, affected tests, findings on changed lines. A commit range is read at `to`; callers and tests are those of the working tree |
| `sync_after_edit` | `files` (uncommitted changes), `summary`, `record_memory` (true), `run_checks` (true) | Re-indexes, checks the touched files (all findings, not only new ones) and import cycles, lists tests to run, records a session note |

## Git

These need `git` and a git repository.

| Tool | Parameters (default, range) |
|---|---|
| `get_git_info` | |
| `get_commits` | `limit` (10) |
| `get_file_history` | **`file_path`**, `limit` (10). Follows renames |
| `get_git_blame` | **`file_path`**, `start_line`, `end_line` (without them, lines 1–200) |
| `get_code_hotspots` | `days` (90, up to 36500), `limit` (15). Ranked by churn, most complex function and number of importing files |
| `search_commits` | **`query`** (literal text, any branch), `limit` (10) |
| `get_contributors` | Current branch |
| `get_diff` | `from`, `to` (`HEAD`, or `WORKTREE` for uncommitted changes), `file_path` |
| `get_changed_files` | **`commit_hash`** |

## Sessions

Stored in `.repoquiver/sessions` and kept across restarts. A session holds up to 64 MiB; a message past that is refused. When the directory cannot be written, sessions are kept in memory and the tools say so.

| Tool | Parameters (default) |
|---|---|
| `create_session` | `project_id` (a label; the session is stored in this project) |
| `get_session` | **`session_id`** |
| `list_sessions` | `limit` (20) |
| `add_message` | **`session_id`**, **`role`** (`user`, `assistant`), **`content`** (up to 256 KiB) |
| `get_conversation_history` | **`session_id`**, `limit` (all) |

## Tokens

Counts are estimates fitted to common tokenizers, within about 5% on average for source code.

| Tool | Parameters (default) |
|---|---|
| `get_token_stats` | |

## Monorepos and project history

| Tool | Parameters (default) |
|---|---|
| `detect_monorepo` | `path` |
| `list_projects` | `limit` (10) |
| `search_projects` | **`query`** |
| `get_project_activity` | `path` |

## Resources

| URI | Type | Contents |
|---|---|---|
| `repoquiver://brief` | `text/markdown` | As `get_harness_brief` |
| `repoquiver://repo-map` | `text/plain` | Repository map |
| `repoquiver://audit` | `application/json` | Finding counts by category (first 250 files), import cycles, storage state, largest files |
| `repoquiver://sync-history` | `application/json` | `sync_after_edit` runs of this server process; not those of the `sync` command |
| `repoquiver://git-status` | `application/json` | Branch and uncommitted files |

## Prompts

| Name | Arguments | Purpose |
|---|---|---|
| `autonomous-start` | `task` | Orient in the repository before starting |
| `safe-change-workflow` | **`file_path`**, `symbol` | Check impact before a change and sync after it |
| `post-edit-sync` | `files`, `summary` | Sync after edits |

## Command line

```text
repoquiver [serve] [--project DIR] [--config FILE] [--watch=BOOL] [--refresh-interval D] [--tools core|all] [--lsp] [--lsp-restricted] [--verbose]
                   [--max-file-size N] [--max-files N] [--max-total-size N] [--max-memory N]
                   [--index-timeout D] [--parse-timeout D]
repoquiver init      [--project DIR] [--harness NAME] [--tools core|all] [--lsp] [--dry-run] [--json]
repoquiver uninstall [--project DIR] [--harness NAME] [--dry-run] [--json]
repoquiver sync      [--project DIR] [--files a,b] [--summary TEXT] [--hook]
repoquiver doctor    [--project DIR] [--json]
repoquiver --version | --list-tools | help
```

An argument that is not a flag is refused. A boolean flag takes its value with `=`.

While a server holds the index, `sync` does not index the project again: it starts from the index the server last saved, parses the files that have changed since, and leaves saving to the server. When the server has saved nothing yet, the touched files are not checked.

With `--hook`, `sync` runs as a Claude Code `PostToolUse` hook. It reads the edited file's name from the JSON on stdin and prints nothing unless the uncommitted change to that file removed something still in use, changed a public signature that has callers, or added a risky line. Then it prints the note in `hookSpecificOutput.additionalContext`, which Claude Code gives to the model. It needs git.
