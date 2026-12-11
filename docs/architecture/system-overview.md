# System Overview

RepoQuiver is a single-binary, local-first codebase intelligence MCP server written in Go (`cmd/repoquiver`, `internal/*`), accompanied by an optional React/TypeScript web workbench (`server.ts`, `server/`, `src/`).

## Core Packages (Authoritative Go Engine)

| Package | Responsibility |
|---------|----------------|
| `cmd/repoquiver` | CLI entrypoint (`serve`, `init`, `uninstall`, `sync`, `doctor`), flag/env/YAML config resolution, stdio MCP lifecycle |
| `internal/mcp` | JSON-RPC 2.0 MCP server exposing 40 tools, 5 live resources, and 3 workflow prompts, plus path/secret guards and sync history |
| `internal/indexer` | Workspace discovery, `.gitignore` & secret denylist filtering, parallel worker indexing, local import resolution, DFS import cycle detection |
| `internal/parser` | Tier 1 Go compiler AST (`go/ast`), Tier 2 TS/JS/Python/Rust structural extractors, Tier 3 generic language extractors |
| `internal/graph` | Directed dependency graph (`File -> Dependency`), reverse adjacency lookup, and iterative PageRank centrality |
| `internal/smartsearch` | BM25 lexical search, weighted concept expansion (`semantic_search`), heuristic static pattern checks with `[REDACTED]` secret redaction |
| `internal/context` | Token-budgeted (`~4 chars/token` heuristic) context packing across full file, symbol excerpt, and outline tiers |
| `internal/git` | Local Git CLI wrapper for commits, blame, diffs, hotspots (churn × complexity × fan-in), and co-change coupling |
| `internal/storage` / `internal/datadir` | Embedded BadgerDB storage under `<project>/.repoquiver/` with OS file locking and explicit `DEGRADED (memory-only)` fallback |
| `internal/watcher` | Always-on `fsnotify` incremental file watcher with debounced re-indexing |
| `internal/harness` | Auto-detection, non-destructive merging (`init`), `--dry-run` preview, and reversible `uninstall` across AI coding harnesses |

## Optional Thin Client

When the optional web workbench (`server.ts`) launches, `server/mcpBridge.ts` automatically probes `REPOQUIVER_BIN`, `./bin/repoquiver`, and system `PATH` for the compiled Go binary. When found, tool calls, resource reads, and prompt renderings delegate directly to the Go engine over stdio JSON-RPC. Only when no Go binary is present does the server fall back to the local TypeScript preview engine (`server/engine.ts`).
