# RepoQuiver Threat Model

## Scope & Assets Protected

RepoQuiver executes locally inside a developer workstation or CI environment with read access to a single target repository and write access to its own local index/memory directories (`.repoquiver/`, `~/.repoquiver/`) and opt-in harness config files (`repoquiver init`).

**Protected Assets:**
1. Host filesystem outside the configured `PROJECT_PATH`.
2. Repository secrets and credentials (`.env`, private keys, tokens, `.npmrc`, `credentials.json`).
3. Localhost / RFC1918 / cloud-metadata network services reachable from the optional web workbench backend.
4. User-authored AI harness configuration files (`CLAUDE.md`, `.mcp.json`, `.claude/settings.json`, `AGENTS.md`, etc.).

## Threat Matrix & Mitigations

| Threat | Attack Vector | Mitigation Implemented | Verified Where |
| :--- | :--- | :--- | :--- |
| **Path Traversal** | `../../etc/passwd` or absolute path outside `PROJECT_PATH` passed to MCP tools or `/api/file` | Canonical path resolution (`filepath.Clean` + `filepath.Rel` in Go; `path.resolve` + `path.relative` in `readConfinedSourceFile`) rejecting any `..` escape | `internal/mcp/runtime.go`, `server/mcpBridge.ts`, `server/mcpBridge.test.ts` |
| **Symlink Escape** | Symlink inside workspace pointing to `/etc/shadow` or `~/.ssh/id_rsa` | `filepath.EvalSymlinks` (Go) and `fs.realpathSync` (`readConfinedSourceFile`) verified against canonicalized workspace root | `internal/mcp/runtime.go`, `server/mcpBridge.ts`, `server/mcpBridge.test.ts` |
| **Secret File Exfiltration** | Agent or UI requests `.env`, `.env.local`, `server.key`, `id_rsa`, `.npmrc`, `credentials.json` | Explicit secret-file denylist in indexer discovery, watcher, Go MCP handlers, and thin workbench file reader | `internal/indexer/discover.go`, `internal/watcher/watcher.go`, `internal/mcp/runtime.go`, `server/mcpBridge.ts` |
| **Secret Leakage via Static Findings** | `HardcodedSecret` detector prints the literal API key / token in tool output | Automatic redaction replacing matched secret values with `[REDACTED]` before formatting findings | `internal/smartsearch/pattern.go`, Go unit tests |
| **SSRF via Git Clone Import** | Workbench user/API submits `https://169.254.169.254/...`, `https://127.0.0.1/...`, `https://[::1]/...`, `https://10.0.0.1/...`, or `https://user:pass@host/repo` | Strict `validateGitRepoUrl`: HTTPS only, rejects embedded credentials, loopback, `0.0.0.0`, IPv6 private/loopback, RFC1918, `169.254.*`, `.local`, `.internal`; invokes `git` with `execFile` (`--` separator, `GIT_TERMINAL_PROMPT=0`, no shell) | `server/mcpBridge.ts`, `server/mcpBridge.test.ts` |
| **Command Injection via Git Arguments** | Malicious ref or file path starting with `-` (e.g. `--upload-pack=...`) | Argument validation rejecting leading `-`, null bytes, and control chars; `exec.Command` / `execFile` without shell interpolation; `--` path separator | `internal/git/analyzer.go`, `server/mcpBridge.ts` |
| **Destructive Harness Config Overwrite** | `repoquiver init` clobbering user's existing `.mcp.json` or `CLAUDE.md` | Non-destructive JSON key merge, bounded `<!-- REPOQUIVER:AUTO:START/END -->` markdown blocks, `--dry-run`, backup support, and clean `repoquiver uninstall` | `internal/harness/installer.go`, Go unit tests |
| **Context Bomb / Memory Exhaustion** | Huge generated files or massive diffs crashing MCP transport | `1 MiB` index file cap, `5 MiB` analysis read cap, `50,000` file cap, `16 MiB` git stdout cap, `100,000` rune response cap (`60,000` for diffs) | `internal/indexer/discover.go`, `internal/git/analyzer.go`, `internal/mcp/handlers.go` |

## Residual Risks & Operational Guidance

- The optional React workbench (`bun run dev` / `server.ts`) is designed for **local single-user use** and has no authentication. It listens on `127.0.0.1` and checks `Host` and `Origin` headers (`server/requestGuard.ts`). Anyone who can reach it after `HOST` is widened has full access; `Host` checks do not authenticate non-browser clients.
- Static analysis rules (`analyze_code`, `detect_patterns`, `sync_after_edit`) are **heuristic checks** and do not replace dedicated SAST, secret-scanning pre-commit hooks, or dependency auditing tools.
