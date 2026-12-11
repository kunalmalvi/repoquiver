# Architecture

RepoQuiver follows a **Go-authoritative single-engine architecture** documented in [ADR 0001](docs/adr/0001-authoritative-engine.md). The native Go executable (`cmd/repoquiver`) is the canonical production engine for repository indexing, dependency graphing, search, static screening, session memory, and MCP protocol serving.

The React/TypeScript web workbench (`server.ts`, `server/`, `src/`) is retained strictly as an **optional local thin client** for visual exploration, diagnostics, and Streamable HTTP MCP previews. When a compiled Go binary is present (via `REPOQUIVER_BIN`, `./bin/repoquiver`, or system `PATH`), the workbench delegates MCP tool execution, resource reads, and prompt rendering directly to the authoritative Go engine over stdio JSON-RPC.

---

## System Topology

```text
             AI CODING HARNESSES
     Claude Code · Codex · Cursor · Windsurf · VS Code · Cline
                     |
               MCP Protocol (stdio)
                     v
          +---------------------+
          | REPOQUIVER GO CORE  |  <-- Single Authoritative Engine (zero Node.js required)
          |  cmd/repoquiver     |
          |  ├─ internal/mcp    |  40 tools · 5 live resources · 3 workflow prompts
          |  ├─ internal/indexer|  16-lang discovery, secret denylist, import graph, cycles
          |  ├─ internal/parser |  Tier 1 Go AST · Tier 2 TS/JS/Py/Rust · Tier 3 generic
          |  ├─ internal/graph  |  Directed import graph & personalized PageRank
          |  ├─ internal/search |  BM25 lexical search & concept expansion
          |  ├─ internal/context|  Token-budgeted (~chars/4) context packer
          |  ├─ internal/git    |  Git log, blame, diff, hotspots, co-change coupling
          |  ├─ internal/watcher|  Always-on fsnotify incremental updater
          |  ├─ internal/storage|  BadgerDB + process lock (explicit degraded mem fallback)
          |  └─ internal/harness|  Non-destructive init, dry-run, and reversible uninstall
          +----------+----------+
                     |
          +----------+----------+
          v                     v
    Target Repository      Local Storage
    Source Code & Git      <project>/.repoquiver/
                     |
           (Optional Thin Client)
                     v
       React/TS Workbench (server.ts + src/)
       Delegates to Go binary when available;
       TS fallback preview only when Go binary is absent.
```

---

## Runtime Modes

| Mode | Authority | Storage | Watching | Use Case |
|------|-----------|---------|----------|----------|
| **Go Stdio Binary (`repoquiver`)** | **Authoritative Production Engine** | BadgerDB (`<project>/.repoquiver/`) with lockfile & explicit `DEGRADED (memory-only)` fallback | `fsnotify` enabled by default (`--watch=true`) | Daily AI coding harnesses, CI, Docker, low memory overhead |
| **Optional Workbench + Go Bridge** | Thin client delegating to Go core | Authoritative Go core BadgerDB | Go `fsnotify` + optional bridge sync | Visual architecture & graph explorer, Streamable HTTP `/mcp` |
| **TS Fallback Preview (No Go Binary)** | Development fallback only | In-memory graph + JSON journal under `.repoquiver/` | Debounced `fs.watch` | Preview environments where no Go toolchain/binary is installed |

---

## Indexing & Multi-Language Pipeline

### 1. Discovery, Filtering & Secret Protection
- Honors `.gitignore` patterns and skips VCS/artifact directories (`.git`, `.repoquiver`, `node_modules`, `vendor`, `dist`, `build`, `target`, `__pycache__`).
- Enforces the **secret file denylist** (`indexer.IsSecretFile` in Go; `isSecretFile` in TS): skips `.env`, `.env.*` (allowing `.env.example`, `.env.sample`, `.env.template`), private key files (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `id_rsa*`, `id_ed25519*`), and credential files (`.npmrc`, `.pypirc`, `.netrc`, `credentials.json`, `service-account*.json`).
- Skips binary files (NUL byte detection), minified files (average line length > 400 bytes), files larger than `1 MiB` (`indexer.MaxFileSize`), and stops safely at `50,000` files (`indexer.MaxFiles`).
- Incremental refresh compares size and modification timestamps (`--refresh-interval`, default `2s`).

### 2. Parser Fidelity Tiers (16 Languages)

| Tier | Languages | Parser Implementation | Honest Limitations |
|------|-----------|-----------------------|--------------------|
| **Tier 1 (Compiler AST)** | Go (`.go`) | Standard library `go/parser` + `go/ast` | Syntax-level AST; does not run full `go/types` cross-package type inference |
| **Tier 2 (Specialized Extractors)** | TypeScript, JavaScript, Python, Rust | Dedicated parsers (`js_parser.go`, `python_parser.go`, `rust_parser.go`) + `tsconfig.json` alias resolution | Structural/regex-driven; complex macros, dynamic imports, or metaprogramming may be missed |
| **Tier 3 (Generic Heuristics)** | Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, Protobuf, GraphQL, SQL | `generic_parser.go` regex/line rules | Best-effort symbol and import extraction; not compiler-grade |

See [docs/engineering/language-support-matrix.md](docs/engineering/language-support-matrix.md) for the complete breakdown.

### 3. Dependency Graph, PageRank & Cycle Detection
- **Directed Graph**: Edge `A -> B` represents local file `A` importing local file `B`.
- **PageRank Centrality**: Iterative PageRank (`damping = 0.85`, optional personalization toward `focus_files`) ranks architectural importance for `get_repo_map`, `get_harness_brief`, and `get_task_context`.
- **Cycle Detection**: Deterministic DFS traversal (`internal/indexer/audit.go` `FindImportCycles`) detects circular local import loops for `repoquiver://audit`, `sync_after_edit`, and `doctor`.

---

## Search, Context Packing & Static Screening

- **BM25 Lexical Search (`search_codebase`)**: Scores path, symbol, and content matches with glob, regex, language, and exclusion filters.
- **Concept-Expanded Lexical Search (`semantic_search`)**: Maps high-level engineering terms (`authentication`, `database`, `caching`, `networking`, `concurrency`, `testing`, etc.) to weighted code keywords. Does not use neural vector embeddings.
- **Token-Budgeted Context Packing (`get_task_context`)**: Combines search candidates (or anchor file) with 1-hop import neighbors and packs full source, symbol excerpts, or signature outlines within `max_tokens` using a fast approximate `~4 chars/token` heuristic.
- **Heuristic Static Analysis (`detect_patterns`, `analyze_code`, `sync_after_edit`)**: Screens for hardcoded secrets (with automatic `[REDACTED]` value redaction), SQL/command injection patterns, insecure TLS, weak cryptography, swallowed errors, unclosed resources, deep nesting, complexity hotspots, and duplicate blocks.

---

## Security & Concurrency Model

- **Process Locking & Explicit Degradation**: `<project>/.repoquiver/` acquires an OS lock (`internal/datadir`). If locked by another process, the Go core falls back to memory-only storage and surfaces an explicit `DEGRADED (memory-only)` status in `doctor`, `get_harness_brief`, and `get_token_stats`.
- **Path & Symlink Confinement**: All file reads validate both lexical path prefix and resolved symlink targets (`filepath.EvalSymlinks` / `fs.realpathSync`) against the workspace root, and block denylisted secret files.
- **Reversible Harness Management**: `init` and `uninstall` support `--dry-run`, non-destructively merge/strip only RepoQuiver's JSON entries and `<!-- REPOQUIVER:AUTO:START/END -->` markdown sections.
- **SSRF-Protected Cloning**: Optional workbench repo cloning enforces `https://` public hosts and rejects loopback, RFC 1918 private IPs, link-local metadata (`169.254.0.0/16`), CGNAT, `.local`/`.internal`, and embedded credentials.

Deep-dive architecture notes live in [`docs/architecture/`](docs/architecture/system-overview.md) and [`docs/security/`](docs/security/threat-model.md).
