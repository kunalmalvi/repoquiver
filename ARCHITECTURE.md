# Architecture

RepoQuiver is built around a dual-runtime design that shares one **40-tool MCP contract** and autonomous lifecycle protocol:

1. **Native Go MCP Stdio Server (`cmd/repoquiver`, `internal/`)** — a single static Go binary with BadgerDB persistence, `go/ast` + multi-language parsing, and `fsnotify` live watching.
2. **Node.js Autonomous MCP Runtime & Interactive Workbench (`server.ts`, `server/`, `src/`)** — a zero-dependency 16-language TypeScript engine exposing Streamable HTTP (`POST /mcp`), standalone stdio (`node server/mcpStdio.ts`), automatic harness config/hook installation, and a 9-view React workbench. When a compiled Go binary is provided via `REPOQUIVER_BIN`, `RepoQuiverRuntime` can also bridge tool calls directly to the Go subprocess with automatic fallback to the native engine.

```text
                       AI Harnesses (Claude Code, Cursor, Windsurf, VS Code, Codex, Cline)
                        |                              |                             |
             stdio (Go binary)              stdio (Node.js)              Streamable HTTP (POST /mcp)
                        v                              v                             v
         +-----------------------------+    +----------------------------------------------------+
         | cmd/repoquiver (Go 1.23)    |    | server/mcpStdio.ts  |  server.ts (Express + Vite)  |
         |  - internal/mcp (40 tools,  |    |   └─ server/mcpProtocol.ts (JSON-RPC 2.0:          |
         |    2 core resources)        |    |        40 tools, 5 resources, 3 prompts)           |
         |  - internal/watcher         |    |   └─ server/mcpBridge.ts (Hybrid Runtime)          |
         |    (fsnotify, default ON)   |    |   └─ server/engine.ts (16-lang engine + fs.watch)  |
         |  - internal/indexer + graph |    |   └─ server/harnessConfig.ts (rules + hooks)       |
         |  - internal/storage         |    |   └─ src/ (9-view React + Tailwind Workbench)      |
         |    (BadgerDB per-project)   |    +----------------------------------------------------+
         +-----------------------------+
```

## Startup & Live Auto-Watch

### Go Binary (`cmd/repoquiver/main.go`)

1. Loads configuration with precedence: **CLI flags > environment variables > YAML config file > defaults**.
2. `Watch` defaults to **`true`** (`--watch=false` or `WATCH=false` disables it).
3. Opens per-project BadgerDB storage at `<project>/.repoquiver/` (falling back to in-memory storage if locked by another process) and loads the cross-project history index from `HISTORY_DIR`.
4. Registers all **40 MCP tools**, **2 core MCP resources** (`repoquiver://brief`, `repoquiver://repo-map`), and the autonomous `Instructions` string returned during MCP `initialize`.
5. Starts `internal/watcher` (`fsnotify`) to re-index files automatically as they change on disk, launches background warm-up indexing, and serves JSON-RPC 2.0 over stdin/stdout (logs go exclusively to `stderr`).

### Node.js Runtime (`server/mcpBridge.ts`, `server/engine.ts`)

1. Initializes `NativeRepoQuiverEngine` for the active project root (defaulting to `PROJECT_PATH` or `process.cwd()`).
2. Builds the 16-language symbol index and local import graph synchronously on first readiness check, then immediately starts `startAutoWatch()` (debounced recursive filesystem watching with polling fallback on platforms where recursive `fs.watch` is unavailable).
3. Serves:
   - **Streamable HTTP MCP** at `POST /mcp` (via `server.ts`)
   - **Standalone stdio MCP** (via `node server/mcpStdio.ts --project <dir>`)
   - **Interactive Web Workbench & REST APIs** on `http://localhost:3000` (with workspace switching and shallow-clone inspection of public `https://` Git repositories).

## Indexing, Parsing & Import Graph

### Discovery & Filtering
- Walks the repository while honoring `.gitignore` rules and skipping `.git`, `.repoquiver`, `node_modules`, `vendor`, `dist`, `build`, `target`, `__pycache__`, binary files, minified files (average line length > 400 bytes), and files larger than 1 MiB.
- Incremental refresh compares file size and modification time so unchanged files are skipped in milliseconds.

### 16-Language Symbol & Import Extraction

| Language Family | Go Implementation | Node.js Implementation | Local Import Resolution |
|-----------------|-------------------|------------------------|-------------------------|
| Go | `internal/parser/go_parser.go` (`go/ast`) | `server/engine.ts` | Module path from `go.mod` mapped to package directories |
| TypeScript / JavaScript | `internal/parser/js_parser.go` | `server/engine.ts` | Relative paths, index files, `.ts`/`.tsx`/`.js`/`.jsx` extension swaps, and `tsconfig.json` `paths` / `baseUrl` |
| Python | `internal/parser/python_parser.go` | `server/engine.ts` | Relative dot imports (`.`, `..`) and top-level module paths |
| Rust | `internal/parser/rust_parser.go` | `server/engine.ts` | `mod`, `crate::`, `super::`, and `self::` paths |
| Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL | `internal/parser/generic_parser.go` | `server/engine.ts` | Relative `#include`, `require_relative`, `import`, and same-repo package/path matching |

### Dependency Graph & PageRank Centrality
- Directed edges represent local imports (`A -> B` means `A` imports `B`).
- Iterative PageRank (`damping = 0.85`, with optional personalization toward `focus_files`) ranks files by architectural importance for `get_repo_map`, `get_harness_brief`, and `get_task_context`.
- Tarjan/DFS cycle detection identifies circular import chains for `runRepositoryAudit` (`repoquiver://audit`, `/api/audit`) and `sync_after_edit`.

## Search, Context Packing & Impact Analysis

- **Ranked Search (`search_codebase`)**: BM25-weighted scoring across file paths, extracted symbol names, and line contents, with support for globs, language filters, exclusions, and regular expressions.
- **Task Context Packing (`get_task_context`)**: Combines search results (or an anchor `file_path`) with 1-hop import graph neighbors, then packs candidates into `max_tokens` using three progressively tighter representations: full file, symbol-boundary excerpts around matches, and signature-only outlines.
- **Blast-Radius Impact (`analyze_impact`)**: Traverses reverse dependency edges up to `depth` hops, locates word-boundary call sites tagged with enclosing caller symbols, identifies affected test files, and computes git co-change coupling.
- **Static Analysis & Audit (`analyze_code`, `detect_patterns`, `/api/audit`)**: Detects hardcoded secrets, SQL injection, command injection, insecure TLS, weak cryptography, swallowed errors, unclosed resources, deep nesting, high cyclomatic complexity, long functions, duplicate blocks, circular import cycles, and unreferenced modules.

## Autonomous AI Harness Integration

To eliminate manual user prompting, RepoQuiver operates across three layers:

1. **Protocol-Level Instructions & Resources**: `initialize` returns an explicit autonomous lifecycle protocol instructing the AI client to orient via `get_harness_brief` / `repoquiver://brief`, check `analyze_impact` before edits, and call `sync_after_edit` after edits.
2. **Post-Edit Sync & Persistent Memory (`sync_after_edit`)**: Re-indexes modified files, rebuilds the import graph, checks for newly introduced security issues or circular import cycles, finds affected test files, appends an event to the live sync journal (`repoquiver://sync-history`), and persists a concise memory entry into project sessions.
3. **Zero-Touch Config & Hook Installer (`server/harnessConfig.ts`)**: Generates and non-destructively merges harness files directly into the workspace (preserving existing user settings via JSON merging and `<!-- REPOQUIVER:AUTO:START/END -->` markdown markers):
   - **Claude Code**: `.mcp.json`, `.claude/settings.json` (`PostToolUse` hook targeting `Edit|Write|MultiEdit` -> `POST /api/harness/sync`), `CLAUDE.md`
   - **Cursor**: `.cursor/mcp.json`, `.cursor/rules/repoquiver.mdc` (`alwaysApply: true`)
   - **Windsurf**: `.windsurf/mcp.json`, `.windsurfrules`
   - **VS Code / Copilot**: `.vscode/mcp.json`, `.github/copilot-instructions.md`
   - **Universal / HTTP**: `AGENTS.md`, `.mcp.json` (HTTP `/mcp`)

## MCP Safety & Guardrails

- **Path confinement**: Every file or directory argument is resolved against the project root; attempts to escape via `..` or external absolute paths are rejected.
- **Workspace cloning validation**: `/api/workspaces/clone` allows only public `https://` Git URLs (blocking `localhost`, loopback, and non-HTTPS schemes) and isolates clones under the OS temp directory.
- **Panic & error safety**: Go tool handlers are wrapped with `safe()` to convert panics into structured MCP tool errors; large outputs (such as `get_diff`) are capped cleanly with guidance to narrow scope.

## Testing

| Suite | Command | What it verifies |
|-------|---------|------------------|
| Go unit & protocol tests | `go test -race ./...` | Parsers, indexer, import graph, PageRank, context packer, BadgerDB storage, sessions, git analyzer, watcher, config precedence, and all 40 tools over live stdio JSON-RPC (`internal/mcp/mcp_test.go`) |
| Go CLI smoke tests | `cmd/repoquiver/main_test.go` & CI | `--version`, `--list-tools` (40 tools), invalid flags, missing project fast-fail |
| Node.js engine & harness tests | `npm test` (`server/engine.test.ts`, `src/utils/mcpParsers.test.ts`) | Native 16-language indexing, PageRank map, `find_symbol`, `analyze_impact`, `sync_after_edit`, `get_harness_brief`, non-destructive harness installer, and workbench output parsers |
| TypeScript & bundle verification | `npm run lint && npm run build` | Zero type errors (`tsc --noEmit`) and clean Vite production build |
