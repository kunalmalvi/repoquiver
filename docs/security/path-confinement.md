# Path Confinement & Secret Exclusion Specification

Every file path accepted from an MCP client, CLI flag, or optional workbench API passes through a fail-closed confinement pipeline before any filesystem read occurs.

## 1. Path Canonicalization Rules

1. **Workspace Root Normalization:** On startup, `PROJECT_PATH` is resolved to an absolute path and symlink-canonicalized (`filepath.EvalSymlinks` in Go; `fs.realpathSync` in TypeScript).
2. **Lexical Containment Check:** User-supplied relative or absolute paths are cleaned (`filepath.Clean` / `path.resolve`). Computing the relative path against the workspace root must never equal `..` or begin with `../` (`..\` on Windows).
3. **Symlink Containment Check:** For any existing target path, symlinks are fully resolved and re-verified against the canonicalized workspace root. Symlinks pointing outside the project root are rejected.
4. **Regular File & Size Enforcement:** Direct analysis reads reject directories, FIFOs, devices, and files larger than `5 MiB` (`maxToolFileBytes`).

## 2. Secret & Credential File Denylist

Both the Go recursive indexer/watcher (`internal/indexer/discover.go`, `internal/watcher/watcher.go`) and direct file-read helpers (`internal/mcp/runtime.go`, `readConfinedSourceFile` in `server/mcpBridge.ts`) reject paths matching any of these sensitive patterns (case-insensitive):

- Environment files: `.env`, `.env.*` (except safe templates `.env.example`, `.env.sample`, `.env.template`)
- Private keys & certificates: `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `id_rsa`, `id_rsa.*`, `id_ed25519`, `id_ed25519.*`, `id_ecdsa`, `id_dsa`
- Package & cloud credential files: `.npmrc`, `.pypirc`, `.netrc`, `.dockercfg`, `credentials.json`, `service-account*.json`, `secrets.json`, `secrets.yaml`, `secrets.yml`, `secrets.toml`, `.htpasswd`

## 3. Secret Value Redaction

When `HardcodedSecret` matches a line inside an indexed source file (for example, an accidental API key or token literal), RepoQuiver replaces the matched secret literal with `[REDACTED]` before returning the finding through MCP or HTTP APIs.
