# RepoQuiver Repository Audit

**Audit Date:** 2026-12-11
**Scope:** Full Go core (`cmd/`, `internal/`), TypeScript/Express bridge (`server/`), React workbench (`src/`), installers (`install.sh`, `install.ps1`), CI/CD (`.github/workflows/`), and documentation.

## 1. Executive Summary

RepoQuiver already possessed a solid native Go MCP foundation (40 tools, BadgerDB persistence, `fsnotify` watcher, `go/ast` Go parser, PageRank repo map, BM25 search, git analysis, harness auto-installer) alongside an optional React visual workbench. However, our line-by-line code audit uncovered **6 architectural, accuracy, and security gaps** that required concrete engineering fixes to reach production quality:

| # | Area | Finding in Original Code | Action Taken |
| :--- | :--- | :--- | :--- |
| 1 | **Dual-Engine Parity Drift** | Go exposed 40 tools, 2 resources, 0 prompts; Node exposed 40 tools, 5 resources, 3 prompts + cycle audit. | Promoted Go to the single authoritative engine (ADR 0001) with full 40 tools, 5 resources (`brief`, `repo-map`, `audit`, `sync-history`, `git-status`), 3 workflow prompts (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`), and native cycle/audit analysis. |
| 2 | **Overclaimed Capabilities** | `semantic_search` used synonym expansion without clarifying it is lexical; non-Go parsers are line/regex-based; token counts are `chars/4` estimates; heuristic checks reported "Zero security regressions". | Documented an honest 3-tier language support matrix; labeled `semantic_search` as concept-expanded lexical search; explicitly tagged token counts as `~approx (chars/4 heuristic)`; reframed static findings as heuristic checks. |
| 3 | **SSRF / Private Network Validation** | `validateGitRepoUrl` in `server/mcpBridge.ts` only blocked `localhost` and `127.0.0.1`, omitting IPv6 loopback (`::1`), `0.0.0.0`, RFC1918 private IPs, link-local/cloud metadata (`169.254.*`), `.local`/`.internal`, and embedded URL credentials. | Hardened `validateGitRepoUrl` with strict HTTPS-only, credential-free, public-host validation and unit tests. |
| 4 | **Secret File Access & Raw Secret Leakage** | Neither discovery nor file-read endpoints blocked `.env`, `.pem`, `.key`, `id_rsa`, `.npmrc`, or `credentials.json`; `HardcodedSecret` pattern findings echoed raw matched lines unredacted. | Blocked secret/credential files from both indexing and direct file reads in Go and TypeScript; added automatic value redaction (`[REDACTED]`) on `HardcodedSecret` findings. |
| 5 | **Symlink Confinement & Storage Degraded Visibility** | TypeScript `resolveSafePath` did not verify `realpathSync` against the workspace root; Go's fallback to in-memory storage when BadgerDB fails wasn't surfaced in `get_harness_brief` or `doctor`. | Added `fs.realpathSync` symlink confinement checks in TS (matching Go's `EvalSymlinks`); surfaced explicit storage persistence & degraded-mode status in Go `doctor`, `get_harness_brief`, and `repoquiver://brief`. |
| 6 | **Installer Reversibility & CI Rigor** | `repoquiver init` lacked `--dry-run`, backup, and `uninstall` support; CI lacked `gofmt` verification and automated cross-platform release workflow. | Added `--dry-run`, non-destructive backup, and `repoquiver uninstall` across Go CLI, Node CLI, `install.sh`, and `install.ps1`; upgraded CI and added `.github/workflows/release.yml`. |

## 2. Dependency & Toolchain Findings

- **Node/TypeScript dependencies (`bun audit`)**: 0 known vulnerabilities across 207 resolved packages.
- **Go dependencies (`go.mod`)**: Uses `github.com/mark3labs/mcp-go v0.25.0`, `github.com/dgraph-io/badger/v4`, `github.com/fsnotify/fsnotify`, `gopkg.in/yaml.v3`. All Go changes preserve exact `go.mod`/`go.sum` compatibility while documenting the Go 1.24+ / `mcp-go v1.0.0` upgrade path in `docs/engineering/implementation-roadmap.md`.
- **Container note**: The verification container has Node.js v22.23.5, Bun 1.4.5, Git, and Playwright CLI, and does **not** have the Go toolchain installed locally. All TypeScript tests, builds, linting, and browser checks are executed directly here; Go builds/tests run in GitHub Actions CI (`go test -race ./...`, `go vet ./...`, `gofmt`).
