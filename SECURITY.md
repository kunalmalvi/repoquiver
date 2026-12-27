# Security Policy

## Local-First Privacy Architecture

RepoQuiver executes **100% locally** on your machine or self-hosted environment:

- Source code, symbol graphs, git metadata, and AI session memories never leave your local host.
- No cloud API keys, telemetry beacons, analytics trackers, or external LLM/embedding services are used.
- Per-project data is stored strictly inside `<project>/.repoquiver/` (which should be gitignored) and cross-project history in `HISTORY_DIR`.

## Built-In Security Guardrails

1. **Strict Workspace Path & Symlink Confinement**: Every file and directory parameter passed to MCP tools or `/api/file` is canonicalized and checked against the active workspace root, including symlink realpath resolution (`filepath.EvalSymlinks` / `fs.realpathSync`). Any traversal (`../`), symlink escape, or external absolute path is rejected.
2. **Secret & Credential File Denylist**: Sensitive credential files—including `.env`, `.env.*` (excluding safe templates `.env.example`, `.env.sample`, `.env.template`), private keys (`*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `id_rsa*`, `id_ed25519*`), and auth configs (`.npmrc`, `.pypirc`, `.netrc`, `.htpasswd`, `credentials.json`, `secrets.*`, `service-account*.json`)—are automatically excluded from indexing and blocked from direct file reads.
3. **Automatic Secret Redaction**: When `detect_patterns`, `analyze_code`, or `sync_after_edit` flags a `HardcodedSecret` finding, the matched credential value is automatically replaced with `[REDACTED]` in tool output so secrets are not echoed back into LLM context windows or logs.
4. **Reversible Non-Destructive Harness Operations**: `repoquiver init` and `repoquiver uninstall` validate all target write paths against the workspace root, support `--dry-run` inspection, and only touch RepoQuiver's own JSON keys and `<!-- REPOQUIVER:AUTO:START/END -->` markdown blocks.
5. **SSRF-Hardened Repository Cloning**: The optional workbench clone endpoint (`POST /api/workspaces/clone`) accepts only public `https://` Git URLs without embedded credentials, blocks `localhost`, loopback (`127.0.0.0/8`, `::1`), `0.0.0.0`, RFC 1918 private networks (`10/8`, `172.16/12`, `192.168/16`), link-local/cloud metadata (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`), `.local`/`.internal` domains, passes `--` before the URL, disables interactive credential prompts (`GIT_TERMINAL_PROMPT=0`), and isolates clones under a dedicated temporary directory.
6. **Stdio Protocol Isolation**: MCP stdio runtimes write logs exclusively to `stderr` so JSON-RPC frames on `stdout` cannot be corrupted.
7. **Language Servers Are Opt-In**: Type-aware references start third-party language servers, which can execute code from the project. They run only with `--lsp` / `REPOQUIVER_LSP=1`, are never taken from inside the project, and only indexed files appear in results. They are not sandboxed.
8. **Loopback-Only Workbench**: The optional web workbench (`server.ts`) listens on `127.0.0.1:3000`, rejects requests whose `Host` is not a loopback name, and refuses cross-origin state-changing requests. `HOST` and `ALLOWED_HOSTS` widen this. The workbench has no authentication, so put an authenticating reverse proxy in front of it before doing so.

Detailed security documentation:
- [Threat Model](docs/security/threat-model.md)
- [Privacy Guarantees](docs/security/privacy.md)
- [Path Confinement Specification](docs/security/path-confinement.md)

## Reporting a Vulnerability

If you discover a security vulnerability (such as path traversal, symlink escape, secret leakage, SSRF, or command injection):

1. **Do not** open a public GitHub issue with exploit details.
2. Report it privately via GitHub Security Advisories on the repository, including reproduction steps and affected versions.
3. We aim to acknowledge reports within 48 hours and publish a patched release promptly.
