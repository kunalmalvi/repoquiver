# Security Policy

## Local-First Privacy Architecture

RepoQuiver executes **100% locally** on your machine or self-hosted environment:

- Source code, symbol graphs, git metadata, and AI session memories never leave your local host.
- No cloud API keys, telemetry beacons, analytics trackers, or external indexing services are used.
- Per-project data is stored strictly inside `<project>/.repoquiver/` (which should be gitignored) and cross-project history in `HISTORY_DIR`.

## Built-In Security Guardrails

1. **Strict Workspace Path Confinement**: Every file and directory parameter passed to MCP tools or `/api/file` is canonicalized and verified to stay inside the active project root. Path traversal attempts (`../`, symlinks escaping root, external absolute paths) are rejected.
2. **Safe Harness Installation**: `repoquiver init` and `/api/harness/install*` validate all target write paths against the workspace root and non-destructively merge JSON keys and marked markdown sections without overwriting unrelated user configurations.
3. **Repository Cloning Restrictions**: The optional workbench clone endpoint (`POST /api/workspaces/clone`) accepts only public `https://` Git URLs, blocks `localhost` / loopback / `file://` schemes, passes `--` before the URL to prevent Git option injection, and isolates clones under a dedicated temporary directory.
4. **Stdio Isolation**: MCP stdio runtimes write logs exclusively to `stderr` so protocol frames on `stdout` cannot be corrupted.
5. **Network Binding Note**: The interactive web workbench (`server.ts`) binds to port `3000` by default for local development and container previews. If deploying in a shared network environment, place it behind an authenticated reverse proxy and do not expose `POST /mcp` or `/api/harness/install` directly to untrusted networks.

## Reporting a Vulnerability

If you discover a security vulnerability (such as path traversal, command injection in git wrappers, or unsafe hook generation):

1. **Do not** open a public GitHub issue with exploit details.
2. Report it privately via GitHub Security Advisories on the repository, including reproduction steps and affected versions.
3. We aim to acknowledge reports within 48 hours and provide a patched release as quickly as possible.
