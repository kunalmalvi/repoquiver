# Indexing Pipeline

The RepoQuiver indexing pipeline (`internal/indexer`) transforms a target repository on disk into a structured, incrementally maintained symbol and dependency index.

## Pipeline Stages

1. **Workspace Canonicalization**: Resolves the target repository root and verifies containment boundaries.
2. **File Discovery & Filtering (`discover.go`)**:
   - Honors `.gitignore` patterns and skips `.git`, `.repoquiver`, `node_modules`, `vendor`, `dist`, `build`, `target`, and `__pycache__`.
   - Enforces `IsSecretFile(rel)` to exclude `.env`, `.env.*` (except safe templates `.env.example`, `.env.sample`, `.env.template`), private keys (`*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`), and credential files (`.npmrc`, `.netrc`, `credentials.json`, `service-account*.json`).
   - Enforces hard safety ceilings: `MaxFileSize = 1 MiB`, `MaxFiles = 50,000`, binary NUL-byte skip, and minified file skip (average line length > 400 bytes).
3. **Incremental Change Detection**: Compares `mtime` and file size against stored metadata so unchanged files are skipped in milliseconds during startup rescans and `--refresh-interval` checks.
4. **Parallel Parsing**: Distributes changed files across worker goroutines (`WORKERS`, bounded 1–64) into language-specific parsers (`internal/parser`).
5. **Local Import Resolution & Graph Rebuild**: Resolves Go module paths (`go.mod`), TypeScript/JS relative paths and `tsconfig.json` aliases, Python relative/module imports, Rust `mod`/`crate::`/`super::`, and generic relative includes into local workspace edges.
6. **Persistence & Live Watching**: Persists index snapshots into `<project>/.repoquiver/` (BadgerDB) when the lock is acquired; `internal/watcher` (`fsnotify`) streams disk creates, writes, and deletes incrementally.
