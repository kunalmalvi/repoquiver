# RepoQuiver Engineering & Security Walkthrough

This walkthrough summarizes the v1.4.0 architectural consolidation, security hardening, and verification proofs executed for RepoQuiver.

## Architecture Consolidation (ADR 0001)

- **Single Authoritative Engine**: The Go binary (`cmd/repoquiver`, `internal/*`) is designated as the canonical production intelligence engine ([docs/adr/0001-authoritative-engine.md](docs/adr/0001-authoritative-engine.md)), achieving full **40 tools · 5 live resources · 3 workflow prompts** MCP parity, deterministic local import cycle detection (`internal/indexer/audit.go`), thread-safe sync history tracking, explicit `DEGRADED (memory-only)` BadgerDB fallback notices, and reversible `uninstall` + `--dry-run` CLI flows.
- **Optional Thin Workbench Client**: `server/mcpBridge.ts` automatically probes `REPOQUIVER_BIN`, `./bin/repoquiver`, and system `PATH` for the compiled Go binary, delegating tools, resources, and prompts to Go when available and transparently displaying the active runtime mode in the React sidebar (`Go Authoritative Core` vs `TS Fallback Preview`).

---

# Security Summary

| Control Area | Vulnerability / Risk Addressed | Mitigation Implemented | Files |
|--------------|-------------------------------|------------------------|-------|
| **SSRF Protection on Git Cloning** | Malicious clone URLs targeting loopback (`127.0.0.1`, `::1`), cloud metadata (`169.254.169.254`), RFC 1918 private LANs (`10/8`, `172.16/12`, `192.168/16`), CGNAT, `.local`/`.internal`, or embedded credentials | Strict `validateGitRepoUrl` allowlisting public `https://` hosts only, rejecting private/loopback/link-local/decimal IPv4/raw IPv6/embedded-auth URLs, passing `--` separator, and disabling credential prompts (`GIT_TERMINAL_PROMPT=0`) | `server/mcpBridge.ts` |
| **Secret & Credential File Denylist** | Indexing or exposing `.env`, private keys (`*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`), `.npmrc`, `.netrc`, `credentials.json`, or `service-account*.json` into LLM context | Shared denylist `IsSecretFile` (Go) and `isSecretFile` (TS) enforced during workspace discovery/indexing AND direct file reads while still allowing safe templates (`.env.example`, `.env.sample`, `.env.template`) | `internal/indexer/discover.go`, `internal/mcp/runtime.go`, `server/engine.ts` |
| **Secret Literal Redaction** | Static pattern scanner echoing raw secret literals back into MCP tool output / LLM context windows | `redactSecretLine` redacts matched credential values in `HardcodedSecret` findings as `[REDACTED]` in both Go and TypeScript | `internal/smartsearch/pattern.go`, `server/engine.ts` |
| **Symlink & Path Escape Confinement** | Reading files outside the active workspace via `../` traversal or symlinks pointing outside the repo root | Canonical prefix checks plus realpath symlink resolution (`filepath.EvalSymlinks` in Go; `fs.realpathSync` in TS) rejecting any target outside the canonical workspace root | `internal/mcp/runtime.go`, `server/engine.ts` |
| **Reversible Non-Destructive Harness Config** | Clobbering existing user MCP configs, hooks, or markdown docs during install/uninstall | `--dry-run` preview mode and non-destructive `uninstall` stripping only RepoQuiver's JSON entries, hooks, and `<!-- REPOQUIVER:AUTO:START/END -->` sections | `internal/harness/installer.go`, `cmd/repoquiver/main.go`, `server/harnessConfig.ts`, `server/cli.ts` |

---

## PoC Verification

All TypeScript/Node.js security controls are verified automatically via `npm test` (`server/engine.test.ts`), and corresponding Go unit/integration tests are implemented in `internal/smartsearch/smartsearch_test.go`, `internal/harness/installer_test.go`, `internal/mcp/mcp_test.go`, and `cmd/repoquiver/main_test.go` (executed in Go CI via `go test -race -count=1 ./...`):

1. **SSRF Block PoC (`validateGitRepoUrl`)**:
   - Rejected: `http://github.com/org/repo`, `file:///etc/passwd`, `https://127.0.0.1/repo`, `https://169.254.169.254/latest/meta-data`, `https://10.0.0.1/internal`, `https://192.168.1.5/repo`, `https://172.16.0.2/repo`, `https://user:pass@github.com/org/repo`, `https://service.internal/repo`.
   - Accepted: `https://github.com/kunalmalvi/repoquiver.git`.
2. **Secret File Exclusion & Direct-Read Block PoC (`isSecretFile` + `readSourceFile`)**:
   - `.env`, `secrets/prod.pem`, and `.npmrc` are excluded from the repository index and rejected with `"Access denied: secret/credential file"` when requested directly; `.env.example` remains readable.
3. **Secret Value Redaction PoC (`detect_patterns` / `HardcodedSecret`)**:
   - Scanning a file containing a synthetic `sk-` API token reports the `HardcodedSecret` finding with `[REDACTED]` and asserts the raw secret literal never appears in the returned text.
4. **Symlink Escape Confinement PoC (`resolveSafePath`)**:
   - A symlink inside the workspace pointing to an external temporary file outside the repository root is rejected with a confinement error.
5. **Dry-Run & Reversible Uninstall PoC (`installAutoHarnesses`, `uninstallHarnesses`, `server/cli.ts uninstall`)**:
   - `dryRun: true` reports planned files without creating them on disk.
   - Installing alongside pre-existing unrelated MCP servers and custom markdown prose, then running `uninstall`, cleanly removes RepoQuiver's keys/hooks/marked blocks while preserving 100% of pre-existing user entries.
