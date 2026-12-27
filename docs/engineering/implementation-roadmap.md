# Implementation Roadmap

## Completed (v1.4.0 — Engineering Excellence & Security Hardening)

- [x] Established Go (`cmd/repoquiver`, `internal/*`) as the single authoritative codebase intelligence engine (ADR 0001).
- [x] Achieved full MCP parity in Go: **40 tools, 5 live resources (`brief`, `repo-map`, `audit`, `sync-history`, `git-status`), and 3 workflow prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`)**.
- [x] Added native Go import-cycle detection (`FindImportCycles`) and structured repository audit (`RunAudit`).
- [x] Hardened security across both Go core and optional TypeScript bridge:
  - Blocked secret/credential files (`.env*`, `*.pem`, `*.key`, `id_rsa`, `.npmrc`, `credentials.json`, etc.) from indexing and reading.
  - Redacted raw secret values (`[REDACTED]`) in `HardcodedSecret` static analysis findings.
  - Hardened `validateGitRepoUrl` against SSRF (IPv4/IPv6 loopback, RFC1918 private IPs, `169.254.*` link-local/metadata, `.local`/`.internal`, embedded credentials).
  - Enforced `realpath` symlink confinement in both Go and TypeScript.
- [x] Added `--dry-run`, non-destructive backup, and `repoquiver uninstall` across Go CLI, Node CLI, `install.sh`, and `install.ps1`.
- [x] Surfaced explicit degraded-storage visibility, honest parser tier disclosures, lexical concept-search labeling, and approximate token disclosures (`~approx chars/4`).
- [x] Created vector brand identity (`brand/`) and refreshed all root and `docs/` documentation, CI, and cross-platform release workflow.

## Next Milestones

### v1.5.0 — Toolchain & Native HTTP
- Upgrade Go module to Go 1.24+ and `github.com/mark3labs/mcp-go v1.0.0+` (with updated `go.sum` verified via `go mod verify` and `go test -race ./...`).
- Add native `--http` streamable MCP endpoint directly inside `cmd/repoquiver` so HTTP MCP clients need zero Node.js runtime.
- Add `tsconfig.json` path-alias resolution (`paths` / `baseUrl`) in `internal/parser/js_parser.go`.

### v2.0.0 — Expanded Tier 1 AST & Optional Embeddings
- Type-aware references (LSP) and Tree-sitter grammars for Java and C/C++. Tree-sitter parsing for TypeScript, JavaScript, Python, and Rust shipped in v1.7.0.
- Add pluggable local embedding adapter interface for optional hybrid dense + BM25 search while keeping zero-dependency BM25 + concept expansion as the default.
- Add `go test -bench=.` performance regression tracking in CI across small, medium, and monorepo fixtures.
