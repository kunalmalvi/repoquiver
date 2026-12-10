# Changelog

All notable changes to RepoQuiver are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.3.0] - 2026-12-10

### Added
- **Zero-Touch AI Harness Bootstrapper (`init`, `sync`, `doctor`)**:
  - Unified CLI subcommands in both Go (`repoquiver init|sync|doctor`) and Node.js (`node server/cli.ts init|sync|doctor|serve`, exposed via `package.json` `bin`).
  - Automatic detection of installed AI harnesses (`--harness auto`) across Claude Code, Cursor, Windsurf, VS Code / Copilot, and Universal (`AGENTS.md`), plus non-destructive JSON and marked-markdown merging.
  - Cross-platform zero-touch installer scripts (`install.sh` and `install.ps1`).
- **Machine-Readable AI Agent Discovery**:
  - Root `llms.txt` and live `GET /llms.txt`, `GET /.well-known/mcp.json`, and `GET /mcp` discovery endpoints.
  - Offline-capable transport-aware Claude Code `PostToolUse` hooks (`repoquiver sync` / `node server/cli.ts sync` for stdio transports, webhook for HTTP transport).
- **Autonomous Lifecycle MCP Tools, Resources, and Prompts**:
  - Added `get_harness_brief` and `sync_after_edit` (bringing the MCP surface to **40 tools**).
  - Added **5 live MCP resources** (`repoquiver://brief`, `repoquiver://repo-map`, `repoquiver://audit`, `repoquiver://sync-history`, `repoquiver://git-status`; core 2 also built into the Go stdio server).
  - Added **3 autonomous MCP prompts** (`autonomous-start`, `safe-change-workflow`, `post-edit-sync`).
- **Streamable HTTP MCP & Interactive Workbench**:
  - Express + Vite server exposing `POST /mcp`, REST endpoints, and a 9-view React workbench including an **AI Harness** bootstrap & protocol verifier view.
  - Zero-dependency 16-language TypeScript native engine (`server/engine.ts`) and standalone Node.js stdio server (`server/mcpStdio.ts`).

### Changed
- Enabled live filesystem auto-watching (`--watch` / `WATCH`) **by default (`true`)** in both the Go binary and Node.js runtime; pass `--watch=false` or `WATCH=false` to disable.
- Updated CI workflow (`.github/workflows/ci.yml`) to verify all 40 tools across Linux, macOS, and Windows plus Node.js typecheck, unit tests, and workbench build.

## [1.2.0] - 2026-12-06

### Added
- Architectural navigation, impact, and review tools: `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes`, `get_git_blame`, and `get_code_hotspots`.
- Expanded multi-language parser coverage to **16 languages** (`generic_parser.go`) alongside `tsconfig.json` path alias resolution.
- Expanded static security/quality pattern checks (command injection, insecure TLS, weak cryptography, swallowed errors, unclosed resources, deep nesting, cyclomatic complexity).

## [1.1.0] - 2026-11-28

### Added
- Token-budgeted `get_task_context` packer with 1-hop import graph expansion and full/excerpt/outline fallback tiers.
- Automatic staleness refresh (`--refresh-interval`) and optional `fsnotify` watcher.
- Persistent per-project sessions and cross-project history index.

## [1.0.0] - 2026-11-15

### Added
- Initial Go MCP stdio server with BadgerDB storage, BM25 search, local import graph, git history tools, and monorepo detection.
