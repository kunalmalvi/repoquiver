# Architecture Decision Record Index

| ADR | Title | Status | Summary |
| :--- | :--- | :--- | :--- |
| [0001](../adr/0001-authoritative-engine.md) | Go Core as the Single Authoritative Engine | Accepted | Establishes the native Go binary (`cmd/repoquiver` + `internal/*`) as the canonical codebase intelligence engine with full MCP parity (40 tools, 5 resources, 3 prompts). Retains the React/Express workbench strictly as an optional thin local client. |

## Core Architectural Principles

1. **Single Authoritative Engine:** No duplicated production indexing engines. Go core is canonical; the web workbench bridges to the Go binary over MCP stdio whenever available and clearly discloses fallback mode when Go is unavailable.
2. **Local-First Embedded Persistence:** Zero mandatory cloud accounts, external databases, or microservices. Index and session state live locally in `.repoquiver/` (BadgerDB) and user-scoped project history (`~/.repoquiver/projects.json`).
3. **Fail-Closed Path & Secret Confinement:** Every file operation canonicalizes paths (including symlinks) against the workspace root and blocks credential/secret files (`.env`, private keys, `.npmrc`, etc.) from indexing and reading.
4. **Honest Precision & Graceful Degradation:** Exact parser tiers, approximate token heuristics (`chars/4`), lexical concept expansion, and storage degradation states are always disclosed explicitly rather than masked.
5. **Reversible Non-Destructive Harness Integration:** All AI harness configurations use safe JSON key merging, bounded markdown marker blocks (`<!-- REPOQUIVER:AUTO:START/END -->`), `--dry-run` previews, and clean `repoquiver uninstall` removal.
