# ADR 0001: Go Core as the Single Authoritative Codebase Intelligence Engine

- **Status:** Accepted & Enforced
- **Date:** 2026-12-11
- **Decision Makers:** RepoQuiver Engineering
- **Supersedes:** Dual-engine Go + TypeScript fallback model

## Context

RepoQuiver previously maintained two parallel codebase intelligence implementations:

1. **Native Go engine** (`cmd/repoquiver`, `internal/*`) with `go/ast` parsing for Go, BadgerDB persistent storage, `fsnotify` filesystem watching, PageRank repo map, BM25 search, git analysis, session storage, harness CLI, and MCP stdio transport.
2. **Duplicate TypeScript engine** (`server/engine.ts`, `server/mcpProtocol.ts`, `server/mcpStdio.ts`, `server/cli.ts`, `server/toolSchemas.ts`, `server/harnessConfig.ts`) originally built to power the optional React visual workbench (`src/`).

Even after earlier parity efforts, keeping a silent TypeScript fallback created structural architectural hazards:
- Conflicting symbols, dependency edges, search scores, and audit findings whenever the Go binary was absent vs present.
- Dual maintenance burden across 40 tools, 16 language parsers, and security policies.
- Mixed package managers (`bun.lock` committed while CI ran unpinned `npm install`).

## Decision

**Eliminate the duplicate TypeScript intelligence engine completely.**

1. **Removed duplicate TS modules**: Deleted `server/engine.ts`, `server/mcpProtocol.ts`, `server/mcpStdio.ts`, `server/cli.ts`, `server/toolSchemas.ts`, and `server/harnessConfig.ts`.
2. **Strict Go-Only Bridge (`server/mcpBridge.ts` + `server.ts`)**: The optional local workbench connects exclusively to the compiled Go `repoquiver` binary over stdio JSON-RPC 2.0 (`GoMcpBridge`) and invokes Go CLI subcommands (`doctor`, `init`, `uninstall`, `sync`).
3. **Explicit Availability Error (Zero Silent Fallback)**: If the Go binary is unavailable, `/api/health` and all intelligence/MCP routes return HTTP `503 Service Unavailable` (`GO_ENGINE_UNAVAILABLE`) with searched binary paths and install instructions, and the React UI renders `GoEngineUnavailableState`.
4. **Zero Node.js Requirement for Core Product**: The Go binary (`cmd/repoquiver`) operates completely standalone without Node.js, Bun, npm, or a browser.
5. **Standardized Optional Frontend Tooling**: Standardized on Bun (`bun.lock` + `bun install --frozen-lockfile` in CI).

## Consequences

- **Guaranteed Consistency**: Every MCP tool, resource, prompt, audit finding, and harness config originates from one authoritative Go engine.
- **Explicit Diagnostics**: Users running the optional workbench without the Go binary receive immediate, actionable build/install guidance instead of misleading fallback data.
- **Focused Roadmap**: Future upgrades (Go 1.24+, `mcp-go v1.x`, Tree-sitter AST adapters, tokenizer adapters) land once in Go with zero cross-language duplication.
