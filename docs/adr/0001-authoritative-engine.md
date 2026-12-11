# ADR 0001: Go Core as the Single Authoritative Codebase Intelligence Engine

- **Status:** Accepted
- **Date:** 2026-12-11
- **Decision Makers:** RepoQuiver Engineering
- **Supersedes:** Dual-engine Go + TypeScript parity model

## Context

RepoQuiver previously maintained two parallel codebase intelligence implementations:

1. **Native Go engine** (`cmd/repoquiver`, `internal/*`) with `go/ast` parsing for Go, BadgerDB persistent storage, `fsnotify` filesystem watching, PageRank repo map, BM25 search, git analysis, session storage, and MCP stdio transport.
2. **Node.js / TypeScript implementation** (`server/engine.ts`, `server/mcpProtocol.ts`, `server/cli.ts`) originally built to power the local React visual workbench (`src/`) and HTTP MCP transport (`/mcp`).

Although both exposed a 40-tool contract, they drifted in subtle ways:
- Go registered 40 tools, 2 resources, and 0 prompts; Node registered 40 tools, 5 resources, and 3 prompts.
- Storage backends differed (BadgerDB in Go vs JSON files in Node).
- Dependency cycle auditing and sync-event journaling existed only in Node.
- Maintaining two independent parsers, search scorers, and security filters doubled maintenance cost and risked conflicting answers between CLI/stdio and web views.

## Alternatives Considered

### Option A: Keep both engines as equal peers
- **Pros:** Zero runtime dependency on Go for npm-only setups.
- **Cons:** Permanent parity drift across 40+ tools, parsers, graph algorithms, and security policies; inconsistent answers between stdio and web workbench.
- **Verdict:** Rejected.

### Option B: Delete the React workbench and Node layer completely
- **Pros:** Minimum code surface.
- **Cons:** Removes the optional visual dependency graph inspector, context packer preview, audit dashboard, and browser-based demo/debugging experience.
- **Verdict:** Rejected.

### Option C: Go-First Authoritative Engine + Optional Thin Local Workbench (Chosen)
- **Pros:**
  - Single native Go binary (`repoquiver`) with zero runtime dependency on Node.js, npm, or a browser.
  - Full MCP parity (40 tools, 5 live resources, 3 workflow prompts) implemented authoritatively in Go.
  - Embedded BadgerDB storage, `fsnotify` watcher, native `go/ast` parsing, low startup latency, and cross-platform single-binary distribution.
  - Optional React workbench (`server/mcpBridge.ts` + `src/`) automatically discovers and delegates to the authoritative Go `repoquiver` binary whenever available (`REPOQUIVER_BIN`, system `PATH`, or compiled binary), while clearly labeling its built-in TypeScript fallback as a preview/fallback mode for Go-less environments.
- **Cons:** Requires maintaining a thin HTTP-to-stdio bridge (`server/mcpBridge.ts`) and keeping fallback preview security policies aligned with Go.
- **Verdict:** Accepted.

## Consequences

1. **Authoritative Implementation:** All production indexing, MCP tools, MCP resources, MCP prompts, path confinement, secret redaction, harness installation/uninstallation, and CLI workflows live in Go (`cmd/repoquiver` and `internal/*`).
2. **Optional Workbench:** The React + Express workbench is strictly optional. The Go binary functions completely independently without Node.js.
3. **Transparent Runtime Mode:** When the workbench runs, `/api/health` and the UI explicitly report whether it is backed by the `go-mcp` authoritative engine or the `ts-fallback` local preview engine.
4. **Future Dependency Roadmap:** Upgrading Go toolchain (1.24+) and `mcp-go` (v1.0.0+) and adding tree-sitter/LSP parser adapters will happen exclusively in the Go core.
