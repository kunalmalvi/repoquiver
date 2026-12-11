# Feature Completeness & Capability Truth Table

Every capability listed below reflects **verified, implemented behavior** in the repository. Unimplemented or roadmap items are explicitly separated.

| Domain | Capability | Go Authoritative Core | Optional TS Fallback | Precision / Notes |
| :--- | :--- | :--- | :--- | :--- |
| **MCP Protocol** | 40 MCP Tools | Implemented | Implemented | Shared 40-tool contract |
| **MCP Protocol** | 5 Live Resources (`brief`, `repo-map`, `audit`, `sync-history`, `git-status`) | Implemented | Implemented | Bridged to Go when binary available |
| **MCP Protocol** | 3 Workflow Prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`) | Implemented | Implemented | Bridged to Go when binary available |
| **MCP Transport** | Stdio (`stdin`/`stdout`, logs on `stderr`) | Implemented | Implemented (`server/cli.ts`) | Primary transport for AI harnesses |
| **MCP Transport** | Streamable HTTP (`/mcp`) | Via optional bridge | Implemented (`server.ts`) | Optional local workbench & HTTP clients |
| **Indexing** | Incremental mtime + SHA-256 hash scan | Implemented | Implemented | Ignores binaries, minified files, vendor, `.git`, secret files |
| **Indexing** | Embedded Persistent Storage | BadgerDB (`.repoquiver/`) | JSON cache (`.repoquiver/`) | Explicitly reports degraded memory-only mode if lock fails |
| **Indexing** | Live Filesystem Watching | `fsnotify` (recursive, debounced) | `fs.watch` / on-demand refresh | Rescans automatically if watch limit reached |
| **Parsing** | Go AST extraction | `go/parser` + `go/ast` (Tier 1) | Heuristic regex (Tier 2) | Exact AST signatures, doc comments, receivers, ranges in Go core |
| **Parsing** | JS/TS, Python, Rust, Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, SQL, Proto, GraphQL | Regex / brace-tracking (Tier 2–3) | Regex / brace-tracking (Tier 2–3) | See `language-support-matrix.md` |
| **Graph** | Local import resolution & PageRank repo map | Implemented | Implemented | Transitive dependency & dependent traversal |
| **Graph** | Circular import cycle detection | Implemented (`FindImportCycles`) | Implemented | Included in `repoquiver://audit` and `sync_after_edit` |
| **Search** | BM25 lexical + identifier + glob + RE2 regex | Implemented | Implemented | Enclosing symbol tagged on matched lines |
| **Search** | Concept-expanded search (`semantic_search`) | Implemented (21-concept lexicon) | Implemented (concept lexicon) | **Lexical concept expansion** — not vector embeddings |
| **Context** | Token-budgeted task context packing (`get_task_context`) | Implemented | Implemented | Full file / symbol excerpts / outline packing; `~approx (chars/4)` |
| **Git** | Info, commits, file history, blame, hotspots, co-change, diff, review | Implemented | Implemented | Graceful disable if repo is not a git worktree |
| **Static Analysis** | Heuristic security, quality, complexity, duplicate hints | Implemented | Implemented | Regex/structural heuristics with `[REDACTED]` secret output |
| **Memory** | Persistent sessions & cross-project history | Implemented | Implemented | Survives restarts |
| **Harnesses** | Auto-detect, `init` (`--dry-run`), `uninstall`, `sync`, `doctor` | Implemented | Implemented | Claude Code, Cursor, Windsurf, VS Code Copilot, Codex/AGENTS.md |

## Roadmap / Explicitly Not Yet Implemented

- **Tree-sitter / LSP Tier 1 parsers** for TypeScript, Python, Rust, and Java (planned for v2.0 in Go core).
- **Optional local vector-embedding search adapter** behind an opt-in interface (currently `semantic_search` is zero-dependency concept-expanded lexical search).
- **Exact model-specific BPE tokenizers** (currently fast zero-dependency `chars/4` approximation).
- **Native Go HTTP transport flag (`--http`)** directly inside `cmd/repoquiver` without the optional Node bridge.
