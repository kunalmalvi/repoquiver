# Security Summary

**Reviewed Files**: 14 (server bridge, HTTP proxy, Go watcher, Go Git analyzer, Go monorepo detector, installer scripts, CI/CD workflows, workbench client)
**Issues Resolved**: 3

### Issues Resolved
| Area | File | Line | What Was Happening | Impact | Status | How It Was Fixed |
|---|---|---|---|---|---|---|
| Silent Uncoordinated Fallback Engine | `server/mcpBridge.ts`, `server.ts` | 164 | When the Go binary was unavailable, the optional web workbench silently fell back to a separate TypeScript indexer and MCP engine, risking divergent security filtering and stale/conflicting workspace data. | Medium | Fixed | Removed the duplicate TypeScript intelligence engine (`server/engine.ts` and companion files) and replaced the bridge with a strict Go-only `GoMcpBridge` returning HTTP `503` diagnostics when disconnected. |
| Unbounded Git Subprocess Stdout | `internal/git/analyzer.go` | 873 | `runGitCommandRaw` buffered full `git` stdout into memory without an upper byte limit or `GIT_TERMINAL_PROMPT=0`, allowing huge diffs to exhaust memory or hang on credential prompts. | Medium | Fixed | Capped stdout reads at 16 MiB via `io.LimitReader` with clean pipe draining and added `GIT_TERMINAL_PROMPT=0`. |
| Watcher Secret Exclusion & Temp-File Noise | `internal/watcher/watcher.go` | 123 | The filesystem watcher ignored dot-prefixed directories but did not apply `indexer.IsSecretFile` to watched file paths or skip editor swap/temp files, and only watched 5 of 16 languages. | Low | Fixed | Added `indexer.IsSecretFile` filtering, editor swap/temp file exclusion, a 4,096-event batch cap, overflow recovery scans, and all 16 language extensions. |

### Safeguards Verified
| Area | File | How It's Protected |
|---|---|---|
| Dependency Security | `bun.lock` (`bun audit`) | Verified 207 frontend/bridge packages with `bun audit` — 0 known vulnerabilities. |
| Path Traversal & Symlink Confinement | `server/mcpBridge.ts`, `internal/mcp/runtime.go` | Canonicalizes workspace root and target paths (`fs.realpathSync` / `filepath.EvalSymlinks`) and rejects any `..` escape or symlink resolving outside the active workspace. |
| Secret File Denylist | `server/mcpBridge.ts`, `internal/indexer/discover.go`, `internal/watcher/watcher.go` | Blocks `.env`, `.env.*` (except safe templates like `.env.example`), private keys (`*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`), `.npmrc`, `.netrc`, `credentials.json`, and `service-account*.json`. |
| Safe Remote Repository Cloning | `server/mcpBridge.ts` | `validateGitRepoUrl` enforces `https://` public hosts only and blocks loopback, RFC 1918 private ranges, cloud metadata (`169.254.169.254`), raw IPv6, `.local`/`.internal`, embedded credentials, and control characters. |
| CI/CD Least Privilege & Provenance | `.github/workflows/ci.yml`, `.github/workflows/release.yml` | Scoped CI tokens to `contents: read`, added `golangci-lint` + `govulncheck` + `bun audit`, and enabled release build provenance attestations (`actions/attest-build-provenance@v2`). |

---

## PoC Verification

### 1. Path Traversal & Symlink Escape Confinement

#### Summary
| Field | Value |
|---|---|
| Issue Type | Path Traversal & Symlink Escape outside Active Workspace |
| Impact | High |
| Affected File | `server/mcpBridge.ts:116` (`readConfinedSourceFile`) |
| Test Scenario | Requesting `../../etc/passwd`, `.env`, and a workspace symlink `escape-link.ts` pointing to an external file in `os.tmpdir()` |

#### How It Was Fixed
`readConfinedSourceFile` canonicalizes both the active workspace root and the target file using `fs.realpathSync`, verifies the relative path never traverses upward (`..`), and enforces `isSecretFile` before and after symlink resolution.

#### Step-by-Step Trace
| Step | What Happens in the Code | Outcome |
|---|---|---|
| 1 | Test requests `readConfinedSourceFile(tmpDir, '../../etc/passwd')` | Relative check (`rel.startsWith('..')`) throws `Path must stay inside the active repository` |
| 2 | Test requests `readConfinedSourceFile(tmpDir, '.env')` | `isSecretFile('.env')` matches denylist and throws `Refusing to read sensitive/secret file` |
| 3 | Test requests `readConfinedSourceFile(tmpDir, 'escape-link.ts')` pointing outside `tmpDir` | `fs.realpathSync` resolves external target; relative check throws `Path resolves outside the active repository` |

#### Conclusion
**Fix Verified** — Verified by automated test suite (`server/mcpBridge.test.ts`); traversal, secret files, and symlink escapes are deterministically blocked.

### 2. Strict Single-Engine Enforcement (No Silent Fallback)

#### Summary
| Field | Value |
|---|---|
| Issue Type | Silent Fallback to Independent Duplicate Engine |
| Impact | Medium |
| Affected File | `server/mcpBridge.ts:288` (`GoMcpBridge.ensureReady`) |
| Test Scenario | Starting `GoMcpBridge` with `REPOQUIVER_BIN` unset/missing and empty `PATH` |

#### How It Was Fixed
Removed the duplicate TypeScript intelligence engine completely; `GoMcpBridge.ensureReady()` probes strictly for the authoritative Go binary and throws `GoEngineUnavailableError` (`503`) with actionable diagnostics when absent.

#### Step-by-Step Trace
| Step | What Happens in the Code | Outcome |
|---|---|---|
| 1 | `GoMcpBridge.ensureReady()` calls `findAvailableGoBinary()` | Returns `{ binaryPath: null, checkedPaths: [...] }` |
| 2 | `ensureReady()` throws `GoEngineUnavailableError` (`GO_ENGINE_UNAVAILABLE`) | Express `/api/health`, `/api/tools`, `/mcp` return HTTP `503` with diagnostics |
| 3 | React workbench receives `503` from `/api/health` | Renders `GoEngineUnavailableState` with install commands and Retry button |

#### Conclusion
**Fix Verified** — Verified by automated tests (`server/mcpBridge.test.ts`) and live browser inspection (`http://localhost:3000`); the workbench never fabricates or falls back to inconsistent TypeScript engine data.
