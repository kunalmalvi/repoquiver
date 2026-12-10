# Architecture

RepoQuiver implements a **dual-runtime, single-contract architecture**. Both the native Go binary and the zero-dependency Node.js runtime expose the exact same **40-tool MCP contract**, autonomous lifecycle protocol, and non-destructive harness installer.

---

## System Topology

```text
           AI Coding Harnesses (Claude Code · Cursor · Windsurf · VS Code · Codex · Cline)
               |                              |                              |
      stdio (Go binary)               stdio (Node.js)            Streamable HTTP (POST /mcp)
               v                              v                              v
  +--------------------------+    +--------------------------------------------------------+
  | cmd/repoquiver (Go 1.23) |    | server/cli.ts (init|serve|sync|doctor)                 |
  |  ├─ internal/harness     |    | server/mcpStdio.ts  |  server.ts (Express + Vite)      |
  |  ├─ internal/mcp         |    |  ├─ GET /llms.txt & /.well-known/mcp.json              |
  |  │   (40 tools, 2 res)   |    |  ├─ server/mcpProtocol.ts (40 tools, 5 res, 3 prompts) |
  |  ├─ internal/watcher     |    |  ├─ server/mcpBridge.ts (Native + optional Go bridge)  |
  |  │   (fsnotify, ON)      |    |  ├─ server/engine.ts (16-lang engine + live fs.watch)  |
  |  ├─ internal/indexer     |    |  ├─ server/harnessConfig.ts (auto-detect + merge)      |
  |  └─ internal/storage     |    |  └─ src/ (9-view React + Tailwind Workbench)           |
  |      (BadgerDB / mem)    |    +--------------------------------------------------------+
  +--------------------------+
```

---

## Runtime Modes

| Mode | Entry Point | Storage | Watching | Ideal Use Case |
|------|-------------|---------|----------|----------------|
| **Go Stdio Binary** | `cmd/repoquiver/main.go` | BadgerDB (`<project>/.repoquiver/`) with automatic in-memory fallback | `fsnotify` enabled by default (`--watch=true`) | Lowest memory footprint, single static executable, CI/Docker |
| **Node.js Stdio CLI** | `server/cli.ts` / `server/mcpStdio.ts` | In-memory graph + JSON session/sync journal under `.repoquiver/` | Debounced `fs.watch` + polling fallback enabled automatically | Zero Go dependency; works anywhere Node.js 22+ is installed |
| **HTTP MCP + Workbench** | `server.ts` (port `3000`) | Native engine (or bridges to Go binary when `REPOQUIVER_BIN` is set) | Live auto-watch + `POST /api/harness/sync` webhook | Visual architecture inspection, HTTP MCP harnesses, team previews |

---

## Indexing & Multi-Language Pipeline

### 1. Discovery & Filtering
- Walks the repository while honoring `.gitignore` patterns and excluding `.git`, `.repoquiver`, `node_modules`, `vendor`, `dist`, `build`, `target`, and `__pycache__`.
- Skips binary files (NUL byte detection), minified files (average line length > 400 bytes), and files larger than 1 MiB.
- Incremental refresh compares file size and modification timestamps so unchanged files are skipped in milliseconds.

### 2. Symbol & Import Extraction (16 Languages)

| Language Family | Go Parser | Node.js Engine | Local Import Resolution |
|-----------------|-----------|----------------|-------------------------|
| **Go** | `internal/parser/go_parser.go` (`go/ast`) | `server/engine.ts` | Maps module prefix from `go.mod` to local package directories |
| **TypeScript / JavaScript** | `internal/parser/js_parser.go` | `server/engine.ts` | Relative paths, `index.*`, `.ts`/`.tsx`/`.js`/`.jsx` extension resolution, `tsconfig.json` `paths` & `baseUrl` |
| **Python** | `internal/parser/python_parser.go` | `server/engine.ts` | Relative dot imports (`.`, `..`) and workspace module paths |
| **Rust** | `internal/parser/rust_parser.go` | `server/engine.ts` | `mod`, `crate::`, `super::`, `self::` |
| **Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL** | `internal/parser/generic_parser.go` | `server/engine.ts` | Relative `#include`, `require_relative`, `import`, and workspace file/package matching |

### 3. Dependency Graph, PageRank & Cycle Detection
- **Graph Model**: Directed graph where edge `A -> B` means file `A` imports local file `B`.
- **PageRank Centrality**: Iterative PageRank (`damping = 0.85`, optional personalization toward `focus_files`) ranks architectural centrality for `get_repo_map`, `get_harness_brief`, and `get_task_context`.
- **Cycle Detection**: DFS/Tarjan cycle traversal surfaces circular import loops in `runRepositoryAudit` (`repoquiver://audit`, `/api/audit`) and `sync_after_edit`.

---

## Search, Context Packing & Impact Algorithms

- **BM25 Search (`search_codebase`)**: Scores file path matches, symbol definition matches, and content line hits; supports globs, regex, language filtering, and path exclusions.
- **Token-Budgeted Context Packing (`get_task_context`)**: Combines top search candidates (or an anchor file) with 1-hop import graph neighbors and packs them into `max_tokens` across three fidelity tiers:
  1. Full source file (highest priority)
  2. Symbol-boundary excerpts around matching lines
  3. Signature-only outlines
- **Blast-Radius Analysis (`analyze_impact`)**: Traverses reverse edges up to `depth` hops, performs comment/string-aware word-boundary reference scanning tagged with enclosing caller symbols, identifies affected test files, and computes historical git co-change coupling.
- **Static Security & Maintainability Analysis**: Detects hardcoded secrets, SQL injection, command injection, insecure TLS, weak cryptography, swallowed errors, unclosed resources, deep nesting, cyclomatic complexity hotspots, long functions, duplicate blocks, and orphan modules.

---

## Autonomous AI Harness Lifecycle

RepoQuiver removes manual operator overhead across four coordinated mechanisms:

1. **Zero-Touch Bootstrap (`init` / `install.sh` / Workbench)**: Detects installed harnesses on the host and workspace (`Detect` in Go / `detectHarnesses` in Node) and non-destructively writes MCP configs, rules, and hooks.
2. **Machine-Readable Discovery (`/llms.txt` & `/.well-known/mcp.json`)**: Lets autonomous agents discover endpoints, CLI bootstrap commands, and tool capabilities programmatically.
3. **Protocol-Level Instructions (`initialize`)**: Instructs connected MCP clients to orient via `get_harness_brief` / `repoquiver://brief`, check `analyze_impact` before edits, and call `sync_after_edit` after edits.
4. **Offline-Capable Post-Edit Hooks**:
   - Stdio harnesses invoke `repoquiver sync --project <root>` (Go) or `node server/cli.ts sync --project <root>` (Node) directly—working 100% offline with zero web server required.
   - HTTP harnesses invoke `POST /api/harness/sync`.

---

## Concurrency, Persistence & Security Model

- **Process Locking (Go)**: `<project>/.repoquiver/` uses OS file locks (`internal/datadir`). If a second Go process opens the same workspace, it gracefully falls back to an in-memory index without failing.
- **Path Confinement**: Every tool and REST handler canonicalizes paths and rejects any target outside the active workspace root.
- **Clone Isolation**: `POST /api/workspaces/clone` validates `https://` public hosts, blocks loopback/local URLs, uses `--` argument separation to prevent Git flag injection, and isolates clones under the OS temp directory.

---

## Verification Matrix

| Layer | Command | Coverage |
|-------|---------|----------|
| **Go unit & protocol suite** | `go test -race -count=1 ./...` | Parsers, indexer, graph/PageRank, context packer, BadgerDB, sessions, git, watcher, harness installer (`internal/harness`), CLI (`init`/`sync`/`doctor`), and all 40 tools over live stdio JSON-RPC |
| **Node.js engine & CLI suite** | `npm test` | 16-language engine, audit/cycles, `sync_after_edit`, JSON-RPC protocol, harness detection, offline vs HTTP hooks, live `server/cli.ts` (`init`, `doctor`, `sync`), and UI parsers |
| **TypeScript & bundle checks** | `npm run lint && npm run build` | Strict typecheck (`tsc --noEmit`) and production Vite build |
