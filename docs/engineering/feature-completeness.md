# Feature Completeness & Capability Truth Table

Every capability listed below reflects **verified, implemented behavior** in the repository. Unimplemented or roadmap items are explicitly separated.

| Domain | Capability | Go Authoritative Core | Optional Thin Workbench | Precision / Notes |
| :--- | :--- | :--- | :--- | :--- |
| **MCP Protocol** | 40 MCP Tools | Implemented | Proxied via `GoMcpBridge` | Single authoritative 40-tool contract |
| **MCP Protocol** | 5 Live Resources (`brief`, `repo-map`, `audit`, `sync-history`, `git-status`) | Implemented | Proxied via `GoMcpBridge` | Returns HTTP `503` if Go binary unavailable |
| **MCP Protocol** | 3 Workflow Prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`) | Implemented | Proxied via `GoMcpBridge` | Returns HTTP `503` if Go binary unavailable |
| **MCP Transport** | Stdio (`stdin`/`stdout`, logs on `stderr`) | Implemented | Spawns Go binary | Primary transport for AI harnesses |
| **MCP Transport** | Streamable HTTP (`/mcp`) | Via thin proxy | `server.ts` -> `GoMcpBridge` | Local workbench & HTTP clients (strictly Go-backed) |
| **Indexing** | Incremental mtime + SHA-256 hash scan | Implemented | Proxied | Ignores binaries, minified files, vendor, `.git`, secret files |
| **Indexing** | Embedded Persistent Storage | BadgerDB (`.repoquiver/`) | Proxied | Explicitly reports degraded memory-only mode if lock fails |
| **Indexing** | Live Filesystem Watching | `fsnotify` (recursive, debounced, 16 languages) | Proxied | Bounded event queue + automatic rescan reconciliation on overflow |
| **Parsing** | Go AST extraction | `go/parser` + `go/ast` (Tier 1) | Proxied | Exact AST signatures, doc comments, receivers, ranges in Go core |
| **Parsing** | JS/TS, Python, Rust | Tree-sitter (Tier 2) | Proxied | See `language-support-matrix.md` |
| **Parsing** | Java, C/C++, C#, Ruby, PHP, Kotlin, Swift, SQL, Proto, GraphQL | Regex / brace-tracking (Tier 3) | Proxied | See `language-support-matrix.md` |
| **Graph** | Local import resolution & PageRank repo map | Implemented | Proxied | Transitive dependency & dependent traversal |
| **Graph** | Circular import cycle detection | Implemented (`FindImportCycles`) | Proxied | Included in `repoquiver://audit` and `sync_after_edit` |
| **Search** | BM25 lexical + identifier + glob + RE2 regex | Implemented | Proxied | Enclosing symbol tagged on matched lines |
| **Search** | Concept-expanded search (`semantic_search`) | Implemented (21-concept lexicon) | Proxied | **Lexical concept expansion** — not vector embeddings |
| **Context** | Token-budgeted task context packing (`get_task_context`) | Implemented | Proxied | Full file / symbol excerpts / outline packing; `~approx (chars/4)` |
| **Git** | Info, commits, file history, blame, hotspots, co-change, diff, review | Implemented | Proxied | 16 MiB stdout cap + non-interactive mode; graceful disable outside git |
| **Static Analysis** | Heuristic security, quality, complexity, duplicate hints | Implemented | Proxied | Regex/structural heuristics with `[REDACTED]` secret output |
| **Memory** | Persistent sessions & cross-project history | Implemented | Proxied | Survives restarts |
| **Harnesses** | Auto-detect, `init` (`--dry-run`), `uninstall`, `sync`, `doctor` | Implemented | Proxied | Claude Code, Cursor, Windsurf, VS Code Copilot, Codex/AGENTS.md |

## Roadmap / Explicitly Not Yet Implemented

- **Type-aware (LSP) analysis** and syntax trees for Java (planned).
- **Optional local vector-embedding search adapter** behind an opt-in interface (currently `semantic_search` is zero-dependency concept-expanded lexical search).
- **Exact model-specific BPE tokenizers** (currently fast zero-dependency `chars/4` approximation).
- **Native Go HTTP transport flag (`--http`)** directly inside `cmd/repoquiver` without the optional Node bridge.
