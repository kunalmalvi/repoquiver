# End-to-End Autonomous Walkthrough

This walkthrough illustrates a complete engineering cycle where an AI coding harness installs, orients, checks impact, edits code, and synchronizes RepoQuiver automatically with zero manual indexing or prompting. Outputs are abridged with `...`.

---

## Stage 1 — Zero-Touch Setup (`init` & `doctor`)

Either the developer or the AI coding agent runs one command in the target repository:

```bash
$ node /path/to/repoquiver/server/cli.ts init --project . --harness auto
RepoQuiver 1.3.0 initialized for /workspace/acme-api
  Transport: stdio-node
  Harnesses: claude, cursor, universal
  Files configured (6): .mcp.json, .claude/settings.json, CLAUDE.md, .cursor/mcp.json, .cursor/rules/repoquiver.mdc, AGENTS.md
  Initial index: 148 source files ready (40 MCP tools)
  Next: open your AI coding harness in this workspace — RepoQuiver operates automatically.

$ node /path/to/repoquiver/server/cli.ts doctor --project .
RepoQuiver Doctor (1.3.0)
  Node.js:            v22.x
  Git:                git version 2.47.x
  Project:            /workspace/acme-api
  Indexed files:      148 (40 MCP tools ready)
  Detected harnesses: claude, cursor, universal
  Installed configs:  claude, cursor, universal
```

---

## Stage 2 — Autonomous First-Turn Orientation (`get_harness_brief`)

When a new AI session opens, the harness automatically reads `repoquiver://brief` or calls `get_harness_brief(max_tokens: 2500)`:

```text
# Autonomous RepoQuiver Brief — repoquiver
Workspace: /workspace/repoquiver
Indexed files: 98 | Auto-Watch: active
Git branch: main (0 uncommitted changes)
Last recorded work: Added offline PostToolUse sync hook and discovery endpoints

## Top Architectural Modules (PageRank)
1. internal/mcp/handlers.go — 40 MCP tool handlers
2. server/engine.ts — class NativeRepoQuiverEngine (16-language parser, PageRank, audit, syncAfterEdit)
3. server/harnessConfig.ts — detectHarnesses, generateHarnessBundles, installAutoHarnesses
...
```

---

## Stage 3 — Token-Budgeted Context & Symbol Lookup

Instead of reading dozens of files, the assistant calls `get_task_context` and `find_symbol`:

```text
get_task_context(task: "add configurable max session limit", max_tokens: 3000)
```

```text
# Context for: add configurable max session limit
~2967 of 3000 tokens used: 1 full, 1 excerpts, 0 outlines; 14 more candidates omitted.

1. internal/session/session.go (full, ~1840 tokens) - matches max, session
2. internal/mcp/handlers.go (excerpt, ~1077 tokens) - matches max, session, count
```

```text
find_symbol(query: "SessionManager.CreateSession", include_body: true)
find_references(symbol: "CreateSession", file_path: "internal/session/session.go")
```

---

## Stage 4 — Pre-Edit Blast-Radius Check (`analyze_impact`)

Before modifying `internal/session/session.go`, the assistant automatically inspects dependents, callers, and tests:

```text
analyze_impact(file_path: "internal/session/session.go", symbol: "CreateSession")
```

```text
Impact Analysis for internal/session/session.go (symbol: CreateSession)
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

## Stage 5 — Automatic Post-Edit Sync (`sync_after_edit` & `PostToolUse`)

As edits hit disk, the live watcher refreshes the index automatically. Immediately after editing, both the AI assistant (`sync_after_edit`) and Claude Code's offline `PostToolUse` hook (`repoquiver sync`) verify the workspace:

```text
sync_after_edit(
  files: "internal/session/session.go,internal/mcp/handlers.go",
  summary: "Enforced configurable max session count with eviction"
)
```

```text
# Post-Edit Auto-Sync Complete (14ms)
Index updated: 98 files indexed
Touched files (2): internal/session/session.go, internal/mcp/handlers.go
Regressions / alerts in touched files: 0
Circular import cycles: 0
Impacted dependents: 2 | Affected test files: 2

## Recommended Tests to Run
- internal/mcp/mcp_test.go
- internal/session/session_test.go

Autonomous memory updated: Enforced configurable max session count with eviction
```

---

## Stage 6 — Change Review, Blame & Maintenance Hotspots

Before opening a PR, the assistant runs a one-shot change review and checks churn hotspots:

```text
review_changes(to: "WORKTREE", include_analysis: true)
get_git_blame(file_path: "internal/session/session.go", start_line: 1, end_line: 40)
get_code_hotspots(days: 90, limit: 10)
```

For quick static security testing, `demo/sample.go`, `demo/sample.js`, and `demo/sample.py` contain deliberate security and maintainability issues that trigger `detect_patterns` and `analyze_code`.
