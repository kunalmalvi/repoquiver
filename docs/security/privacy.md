# Privacy & Local-First Data Guarantees

RepoQuiver is built as **100% local-first developer infrastructure**.

## What Stays on Your Machine

- **Source Code & Symbols:** Parsed locally in memory and cached in `<project>/.repoquiver/` (BadgerDB). Never transmitted to external servers.
- **Session & Project Memory:** Stored locally under `<project>/.repoquiver/` and `~/.repoquiver/projects.json` (or `HISTORY_DIR`).
- **Telemetry:** RepoQuiver collects **zero analytics, zero telemetry, and zero crash reports**.

## Network Activity

- **Go Core (`repoquiver` stdio server):** Makes **zero outbound network requests** during indexing, search, graph analysis, git inspection, or MCP serving. The exception is outside its control: if you enable type-aware references (`--lsp`), third-party language servers run on your machine, and RepoQuiver asks them not to download but cannot enforce it.
- **Optional Web Workbench (`/api/project/github`):** Only initiates an outbound `git clone --depth 1` when a user explicitly submits a public HTTPS repository URL in the workspace switcher.
- **Install Scripts (`install.sh` / `install.ps1`):** Download release archives or clone from `github.com/kunalmalvi/repoquiver` only when explicitly invoked by the user.

## Secret Hygiene

- Files matching sensitive credential patterns (`.env`, `.env.*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `id_rsa`, `id_ed25519`, `.npmrc`, `.pypirc`, `credentials.json`, `secrets.*`, etc.) are automatically skipped during indexing and rejected by direct file-read handlers.
- Any potential hardcoded credential flagged inside an indexed source file has its secret value replaced with `[REDACTED]` in tool output.
- Add `.repoquiver/` to your global or project `.gitignore` so local BadgerDB index files are never committed to version control.
