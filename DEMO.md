# Examples & Autonomous Walkthrough

These examples show how an AI coding harness operates RepoQuiver **automatically** from session start through post-edit verification, using real tool outputs from this repository (covering all 40 tools and 16 supported languages). Long outputs are abridged with `...`.

---

## 1. Zero-Input Autonomous Startup

On its first turn in a repository, the AI assistant automatically reads `repoquiver://brief` or calls `get_harness_brief(max_tokens: 2500)`:

```text
# RepoQuiver Autonomous Harness Brief
Project: /workspace/repoquiver
Indexed: 92 files across 16 supported languages | Auto-Watch: active (debounced live sync)
Git: branch main (clean working tree)

## PageRank Architectural Skeleton (Top Files)
1. internal/mcp/handlers.go (rank 0.142, 40 handlers)
   func handleGetHarnessBrief(...)
   func handleSyncAfterEdit(...)
2. server/engine.ts (rank 0.118, class NativeRepoQuiverEngine)
   class NativeRepoQuiverEngine
   method syncAfterEdit(...)
...

## Recent Autonomous AI Memory
- [2026-12-10] Added autonomous PostToolUse sync hook and 5 live MCP resources (0 security regressions, 0 circular imports)
```

No manual prompt or `index_project` call is needed — the assistant immediately knows the codebase architecture, active git state, and what previous sessions accomplished.

---

## 2. Gathering Task Context Within a Token Budget

> "I need to add a maximum number of sessions. Gather the relevant code."

The assistant calls `get_task_context(task: "add a max session count", max_tokens: 3000)`:

````text
# Context for: add a max session count

~2967 of 3000 tokens used: 1 full, 1 excerpts, 0 outlines; 14 more candidates omitted.

1. internal/session/session.go (full, ~1840 tokens) - matches max, session
2. internal/mcp/handlers.go (excerpt, ~1077 tokens) - matches max, session, count

Also relevant (not included): internal/indexer/indexer.go, internal/project/index.go, ...

## internal/session/session.go

```go
package session
...
```

## internal/mcp/handlers.go

```go
// ... lines 416-440
...
```
````

With an anchor file, the anchor comes first, followed by its local imports and importers:

```text
get_task_context(file_path: "internal/session/session.go", exclude_tests: true)
```

---

## 3. Precision Symbol Navigation & Blast-Radius Impact

Instead of grepping blindly, the assistant jumps straight to symbol definitions and callers:

```text
find_symbol(query: "NativeRepoQuiverEngine.syncAfterEdit", include_body: true)
find_references(symbol: "Save", file_path: "store/store.go")
```

Before modifying a shared module, the assistant automatically checks blast radius with `analyze_impact(file_path: "internal/session/session.go")`:

```text
Impact Analysis for internal/session/session.go
Risk Level: MEDIUM

Direct dependents (2):
  - internal/mcp/handlers.go
  - internal/mcp/runtime.go

Transitive dependents (1):
  - cmd/repoquiver/main.go (depth 2)

Affected test files (2):
  - internal/session/session_test.go
  - internal/mcp/mcp_test.go
```

---

## 4. Ranked, Regex, and Semantic Concept Search

`search_codebase` supports BM25 term search, globs, language/exclude filters, and regular expressions:

```text
search_codebase(query: "session persistence")
search_codebase(query: "internal/**/*_test.go")
search_codebase(query: "func\\s+Save\\(", regex: true, language: "go", exclude: "*_test.go")
```

For conceptual topics, `semantic_search` expands domain terms automatically:

```text
semantic_search(query: "how is the cache evicted")
```

---

## 5. Automatic Live Watching & Post-Edit Sync

Live filesystem watching is **on by default** (`--watch=true` in Go and always-on in Node). Whenever a file is created, edited, or deleted on disk, the index updates automatically without calling `index_project`.

Immediately after completing edits, the AI assistant automatically calls `sync_after_edit`:

```text
sync_after_edit(
  files: "internal/session/session.go,internal/mcp/handlers.go",
  summary: "Added configurable max session cap and updated MCP handlers"
)
```

Output:

```text
# Post-Edit Auto-Sync Report
Trigger: mcp-harness
Re-indexed: 2 modified, 0 added, 0 removed | Import graph rebuilt (0 circular cycles)
Security & Quality Checks: 0 errors, 0 new warnings
Affected Tests to Run:
  - internal/session/session_test.go
  - internal/mcp/mcp_test.go
Persistent Memory: Saved to autonomous project session history.
```

If `sync_after_edit` detects a newly introduced secret, command/SQL injection, or circular import cycle, the AI fixes it before replying to the user.

---

## 6. Reviewing Changes, Blame & Maintenance Hotspots

One-shot review of uncommitted worktree changes (changed hunks, modified symbols, external callers, affected tests, and static analysis):

```text
review_changes(to: "WORKTREE", include_analysis: true)
```

Inspect diffs, structured line-level blame, and churn-weighted complexity hotspots:

```text
get_diff(to: "WORKTREE", file_path: "internal/session")
get_git_blame(file_path: "internal/session/session.go", start_line: 1, end_line: 40)
get_code_hotspots(days: 90, limit: 10)
get_changed_files(commit_hash: "HEAD")
```

---

## 7. Static Security & Quality Checks

`detect_patterns` on `demo/sample.go` with `category: "security"`:

```text
Pattern detection for demo/sample.go:

=== security (1) ===
  [warning] line 8 HardcodedSecret: var apiKey = "sk-1234567890abcdefghijklmnop"
```

The files in `demo/` (`sample.go`, `sample.js`, `sample.py`) contain deliberate issues for testing `analyze_code` and `detect_patterns`.

---

## 8. Index Status & Token Stats

`get_token_stats` reports indexed file counts, language breakdown across all 16 supported languages, token estimates, and persistence status:

```text
Indexed files: 92
Languages: Go 48, TypeScript 36, JavaScript 3, Python 2, ...
Estimated tokens (all files): ~184200
Persistence: on disk (.repoquiver/)
```
