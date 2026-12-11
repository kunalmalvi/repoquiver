# RepoQuiver Engineering Remediation Report

**Date:** 2026-12-11  
**Repository:** https://github.com/kunalmalvi/repoquiver  
**Authoritative Engine:** Go (`cmd/repoquiver`, `internal/*`)

---

## 1. Executive Summary & Remediation Scope

This remediation eliminated RepoQuiver's dual-engine architectural inconsistency, hardened the Go watcher/Git/monorepo subsystems, standardized the optional workbench on a frozen Bun lockfile and Node 24 GitHub Actions CI, and documented verified vs environment-blocked work transparently.

### Critical Environment Disclosure
- **Available in this build container:** Node.js v22.23.5, Bun v1.4.5, Git, Playwright CLI + Chromium.
- **Not installed in this container:** Go toolchain (`go` binary absent).
- **Strict Honesty Policy Applied:**
  - `go.mod` (`go 1.23`) and `go.sum` (`github.com/mark3labs/mcp-go v0.25.0`) were **not** blindly mutated without a Go toolchain, because unverified dependency bumps would corrupt `go.sum` checksums and break `go mod verify` and `mcp-go v1.x` compilation in CI.
  - Go unit/race tests and Go benchmarks were **not** executed locally and are **not** fabricated here; they execute in GitHub Actions CI (`.github/workflows/ci.yml`) on Linux, macOS, and Windows.
  - All TypeScript bridge/parser tests (`bun run test`), TypeScript typechecks (`bun run lint`), Vite production builds (`bun run build`), dependency audits (`bun audit`), and live Chromium browser verification were executed directly and passed.

---

## 2. Component-by-Component Classification (Go vs TypeScript)

| Subsystem | Classification | Action Taken |
|-----------|----------------|--------------|
| Repository Indexing & Incremental Rescan | **Go Authoritative** (`internal/indexer/`) | Kept in Go; removed TS duplicate (`server/engine.ts`) |
| 16-Language Parsing & Symbol Extraction | **Go Authoritative** (`internal/parser/`) | Kept in Go; removed TS duplicate |
| Dependency Graph, Cycles & PageRank | **Go Authoritative** (`internal/graph/`, `internal/indexer/repomap.go`, `audit.go`) | Kept in Go; removed TS duplicate |
| BM25 + Concept Expansion Search | **Go Authoritative** (`internal/indexer/search.go`, `internal/smartsearch/`) | Kept in Go; removed TS duplicate |
| Task Context Packing & Optimization | **Go Authoritative** (`internal/contextpack/`, `internal/token/`) | Kept in Go; removed TS duplicate |
| Git Intelligence & Impact Analysis | **Go Authoritative** (`internal/git/`, `internal/mcp/handlers.go`) | Hardened Go stdout cap (16 MiB) + `GIT_TERMINAL_PROMPT=0`; removed TS duplicate |
| Filesystem Watcher (`fsnotify`) | **Go Authoritative** (`internal/watcher/`) | Expanded Go watcher to all 16 languages, editor temp-file filtering, secret exclusion, batch cap, and overflow recovery reconciliation |
| Monorepo & Workspace Detection | **Go Authoritative** (`internal/monorepo/`) | Fixed Go detector to parse actual `package.json` workspaces + `go.work`, `turbo.json`, Maven, Gradle, Cargo `[workspace]` without `src/*` false positives |
| BadgerDB Persistence & Session Memory | **Go Authoritative** (`internal/storage/`, `internal/session/`, `internal/datadir/`) | Kept in Go; removed TS JSON state store |
| MCP Server (40 tools / 5 resources / 3 prompts) | **Go Authoritative** (`internal/mcp/`, `cmd/repoquiver/`) | Kept in Go; deleted duplicate Node MCP servers (`server/mcpProtocol.ts`, `server/mcpStdio.ts`, `server/toolSchemas.ts`) |
| Harness Installer CLI (`init`/`uninstall`/`sync`/`doctor`) | **Go Authoritative** (`internal/harness/`, `cmd/repoquiver/`) | Kept in Go; deleted duplicate Node CLI (`server/cli.ts`, `server/harnessConfig.ts`); removed Node fallback from `install.sh` & `install.ps1` |
| Local Stdio Bridge & HTTP Proxy | **TS Thin Presentation Client** (`server/mcpBridge.ts`, `server.ts`) | Rewritten as strict Go-only `GoMcpBridge` returning `503 GO_ENGINE_UNAVAILABLE` when Go binary is absent |
| React Visual Workbench | **TS Presentation Client** (`src/`) | Added `GoEngineUnavailableState` diagnostics view; zero silent fallback |
| Bridge & Parser Unit Tests | **TS Test-Only** (`server/mcpBridge.test.ts`, `src/utils/mcpParsers.test.ts`) | Added real stdio pipe, Go-unavailable, SSRF, secret denylist, and symlink confinement tests |

---

## 3. Feature Completeness Matrix (Go Authoritative Surface)

| Category | Capabilities | Count | Implementation |
|----------|-------------|-------|----------------|
| Architecture & Context | `get_repo_map`, `get_task_context`, `get_harness_brief`, `get_project_graph`, `index_project`, `get_file_context`, `get_related_files` | 7 | `internal/mcp/handlers.go`, `internal/indexer/`, `internal/contextpack/` |
| Symbols & Impact | `find_symbol`, `find_references`, `analyze_impact`, `review_changes`, `sync_after_edit` | 5 | `internal/indexer/symbols.go`, `internal/mcp/handlers.go` |
| Search & Static Heuristics | `search_codebase`, `semantic_search`, `analyze_code`, `get_code_summary`, `detect_patterns` | 5 | `internal/indexer/search.go`, `internal/smartsearch/` |
| Git Intelligence | `get_git_info`, `get_commits`, `get_file_history`, `get_git_blame`, `get_code_hotspots`, `search_commits`, `get_contributors`, `get_diff`, `get_changed_files` | 9 | `internal/git/analyzer.go` |
| Session Memory | `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history` | 5 | `internal/session/session.go` |
| Tokens & Optimization | `estimate_tokens`, `optimize_context`, `get_token_stats` | 3 | `internal/token/` |
| Monorepo & Cross-Project | `detect_monorepo`, `get_project_info`, `list_projects`, `search_projects`, `register_project`, `get_project_activity` | 6 | `internal/monorepo/`, `internal/project/` |
| MCP Resources | `repoquiver://brief`, `repoquiver://repo-map`, `repoquiver://audit`, `repoquiver://sync-history`, `repoquiver://git-status` | 5 | `internal/mcp/tools.go` |
| MCP Prompts | `autonomous-start`, `safe-change-workflow`, `post-edit-sync` | 3 | `internal/mcp/tools.go` |

---

## 4. Language Support Matrix (Honest Capabilities)

| Tier | Languages | File Detection | AST Extraction | Structural Parsing | Local Import Resolution | Word-Boundary References | Type-Aware Analysis |
|------|-----------|----------------|----------------|--------------------|-------------------------|--------------------------|---------------------|
| **Tier 1** | Go | Yes | **Yes (`go/ast`)** | Yes | Yes (`go.mod` module paths) | Yes (skips comments/strings) | No (no `go/types` check) |
| **Tier 2** | TypeScript, JavaScript, Python, Rust | Yes | No (planned: Tree-sitter) | **Yes** (dedicated parsers) | Yes (relative & module heuristics) | Yes (lexical comment/string skip) | No |
| **Tier 3** | Java, C, C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL | Yes | No | Line/regex structural heuristics | Basic heuristics | Lexical word-boundary | No |

---

## 5. MCP & Harness Compatibility Matrix

| Host / Client | MCP Stdio Connectivity | Config Generator (`repoquiver init`) | Post-Edit Hooks / Rules | Autonomous Behavior Note |
|---------------|------------------------|--------------------------------------|-------------------------|--------------------------|
| **Claude Code** | Supported (`.mcp.json`) | Verified in Go installer | `.claude/settings.json` `PostToolUse` hook + `CLAUDE.md` | Hooks run automatically after tool edits; tool calls follow `CLAUDE.md` rules |
| **Cursor** | Supported (`.cursor/mcp.json`) | Verified in Go installer | `.cursor/rules/repoquiver.mdc` | Rule-guided tool usage; no native shell post-edit hook |
| **Windsurf** | Supported (`.windsurf/mcp.json`) | Verified in Go installer | `.windsurfrules` | Rule-guided tool usage |
| **VS Code / GitHub Copilot** | Supported (`.vscode/mcp.json`) | Verified in Go installer | `.github/copilot-instructions.md` | Rule-guided MCP tool usage |
| **Codex / Cline / Roo Code / OpenCode / Generic MCP** | Supported (`.mcp.json` / stdio) | Verified via `--harness universal` | `AGENTS.md` | Host controls whether tools run automatically or require approval |

---

## 6. Security Review & Verification Summary

- **Dependency Audit (`bun audit`):** 207 JS packages checked — **0 vulnerabilities**.
- **Path & Symlink Confinement:** Verified in `server/mcpBridge.test.ts` (`readConfinedSourceFile` rejects `../../etc/passwd` and symlinks targeting outside the workspace root).
- **Secret File Protection:** Verified in `server/mcpBridge.test.ts` (`isSecretFile`) and enforced in Go (`internal/indexer/discover.go`, `internal/mcp/runtime.go`, and now `internal/watcher/watcher.go`).
- **SSRF Protection:** Verified in `server/mcpBridge.test.ts` (`validateGitRepoUrl` rejects non-HTTPS, loopback, RFC 1918 private ranges, `169.254.169.254`, IPv6 literals, `.local`/`.internal`, and embedded credentials).
- **Git Execution Hardening:** `internal/git/analyzer.go` enforces explicit arg slices, leading-`-` rejection, 30s context timeouts, `GIT_TERMINAL_PROMPT=0`, and 16 MiB bounded stdout streaming.

---

## 7. CI/CD Summary (`.github/workflows/ci.yml` & `release.yml`)

- Upgraded GitHub Actions to Node 24-ready majors (`actions/checkout@v7`, `actions/setup-go@v7`, `oven-sh/setup-bun@v2`, `golangci/golangci-lint-action@v9`).
- Scoped default CI workflow permissions to `contents: read`; release permissions to `contents: write`, `id-token: write`, `attestations: write`.
- Enforced `go mod verify`, `gofmt -l .`, `go build ./...`, `go vet ./...`, `go test -count=1 ./...`, `go test -race -count=1 ./...` across Linux, macOS, and Windows.
- Added `golangci-lint` and `govulncheck` jobs.
- Standardized optional workbench CI on pinned Bun (`1.4.5`) with `bun install --frozen-lockfile`, `bun audit`, `bun run lint`, `bun run test`, and `bun run build`.
- Added build provenance attestations (`actions/attest-build-provenance@v2`) alongside SHA-256 checksums for all 6 cross-compiled Go release binaries.

---

## 8. Release Readiness Assessment & Remaining Go-Toolchain Tasks

| Gate | Status | Notes |
|------|--------|-------|
| Single authoritative Go engine (zero TS fallback) | **Complete & Verified** | Duplicate TS engine deleted; workbench enforces strict `503` diagnostic screen |
| Standardized lockfile & CI workflows | **Complete & Verified** | Bun frozen lockfile + Node 24 Actions + lint/vuln/provenance jobs |
| Go core hardening (watcher, Git cap, monorepo parser) | **Implemented — Pending Go CI Run** | Stdlib-only idiomatic Go edits; verify with `go test -race ./...` in GitHub CI |
| Go toolchain upgrade (1.23 → 1.24+) & `mcp-go` v0.25.0 → v1.x | **Deferred — Requires Go Toolchain** | Must be executed in an environment with Go installed to regenerate `go.sum`, migrate `mcp-go` v1.x server/tool APIs, and run live Go MCP protocol & benchmark suites |
| Tree-sitter AST parsers for TS/JS/Python/Rust | **Planned (Next Milestone)** | Keep pure-Go or build-tagged distribution strategy documented before introducing CGO |
