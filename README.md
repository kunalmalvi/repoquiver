# RepoQuiver

[![CI](https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml/badge.svg)](https://github.com/kunalmalvi/repoquiver/actions/workflows/ci.yml)
[![Go 1.23+](https://img.shields.io/badge/Go-1.23%2B-00ADD8?logo=go&logoColor=white)](go.mod)
[![Node 22+](https://img.shields.io/badge/Node.js-22%2B-339933?logo=node.js&logoColor=white)](package.json)
[![MCP 2024-11-05](https://img.shields.io/badge/MCP-2024--11--05-1E293B)](API.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**RepoQuiver** is an autonomous, local-first [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server and codebase intelligence workbench for AI coding agents. Point it at any repository and it continuously indexes source code across **16 languages**, builds a local import graph with PageRank centrality, and exposes **40 MCP tools**, **5 live MCP resources**, and **3 autonomous workflow prompts**.

Once installed, AI coding harnesses (**Claude Code**, **Cursor**, **Windsurf**, **VS Code / GitHub Copilot**, **Claude Desktop**, **Codex CLI**, **Cline**, **Roo Code**) operate RepoQuiver completely automatically—orienting on session start, inspecting blast radius before edits, and synchronizing the index, security checks, and persistent project memory after every change with zero manual prompting.

---

## Key Capabilities

| Capability | Details |
|------------|---------|
| **Zero-Touch AI Harness Bootstrap** | One-command `repoquiver init --harness auto` (or `./install.sh` / `.\install.ps1` / workbench one-click) detects installed AI harnesses and non-destructively merges MCP configs, always-on agent rules, and offline-capable `PostToolUse` hooks. |
| **Machine-Readable Self-Install** | Ships [`llms.txt`](llms.txt) and live `GET /llms.txt` + `GET /.well-known/mcp.json` discovery endpoints so AI agents can self-install and verify RepoQuiver autonomously. |
| **Always-On Auto-Watch & Post-Edit Sync** | Live filesystem watching is enabled by default (`--watch=true`). `sync_after_edit` re-indexes touched files, rebuilds the import graph, detects security regressions & circular imports, lists affected tests, and updates persistent project memory. |
| **PageRank Repo Maps & Context Packing** | `get_repo_map` ranks modules by import-graph centrality; `get_task_context` combines BM25 search + 1-hop dependency expansion into token-budgeted full files, symbol excerpts, and signature outlines. |
| **16 Languages & Precision Navigation** | `find_symbol` (qualified `Type.Method` / `Type::method`, `include_body`), `find_references` (comment/string-aware, caller-tagged), `analyze_impact` (transitive dependents, co-change coupling, risk level), and `review_changes`. |
| **Dual Runtime + Live Workbench** | Runs as a single native **Go binary** (BadgerDB + `fsnotify`), a zero-dependency **Node.js 22+ stdio server**, or a **Streamable HTTP `/mcp` server + 9-view interactive Web Workbench**. |

---

## 60-Second Zero-Touch Install

Choose the installation path that matches your environment:

### 1. Automatic Cross-Platform Installer (Go or Node.js)

Detects whether Go 1.23+ or Node.js 22+ is available, installs the runtime, configures all detected AI harnesses in your target repo, and runs `doctor` verification:

```bash
git clone https://github.com/kunalmalvi/repoquiver.git
cd repoquiver

# macOS / Linux
./install.sh --project /path/to/your/repo --harness auto

# Windows PowerShell
.\install.ps1 -Project "C:\path\to\your\repo" -Harness auto
```

### 2. Go Binary (`go install` + `repoquiver init`)

```bash
go install github.com/kunalmalvi/repoquiver/cmd/repoquiver@latest
repoquiver init --project /path/to/your/repo --harness auto
repoquiver doctor --project /path/to/your/repo
```

### 3. Node.js 22+ CLI & Live Web Workbench (Zero Go Required)

```bash
npm install
node server/cli.ts init --project /path/to/your/repo --harness auto
node server/cli.ts doctor --project /path/to/your/repo

# Optional: launch the live Streamable HTTP /mcp server + 9-view interactive workbench
npm run dev   # http://localhost:3000
```

### 4. Let Your AI Coding Agent Self-Install It

Paste this single instruction into Claude Code, Cursor, Windsurf, Copilot, or Codex:

> Read `llms.txt` in `/path/to/repoquiver`, run `init --project . --harness auto` and `doctor --project .`, then use RepoQuiver autonomously (`get_harness_brief`, `analyze_impact`, `sync_after_edit`) for all tasks in this repository.

---

## Autonomous AI Lifecycle

When an AI harness connects, RepoQuiver enforces a closed-loop workflow through MCP `initialize` instructions, workspace agent rules (`CLAUDE.md`, `.cursor/rules/repoquiver.mdc`, `.windsurfrules`, `.github/copilot-instructions.md`, `AGENTS.md`), and `PostToolUse` hooks:

1. **Orient Automatically**: Reads `repoquiver://brief` or calls `get_harness_brief()` on turn 1 to load the PageRank architecture skeleton, recent AI session memory, git branch state, and health summary.
2. **Gather Exact Context**: Calls `get_task_context(task, file_path)` instead of reading dozens of raw files sequentially.
3. **Check Blast Radius Before Edits**: Calls `find_symbol`, `find_references`, and `analyze_impact` to inspect callers, transitive dependents, and affected tests before changing shared code.
4. **Verify & Remember After Edits**: Live filesystem watching updates the index on save, and `sync_after_edit` (invoked by the AI and/or `PostToolUse` hook) verifies zero security regressions or import cycles, lists tests to run, and records persistent memory for future sessions.

---

## Supported AI Harnesses

Every harness bundle merges **non-destructively** into existing workspace files:

| Harness | Files Configured Automatically | Post-Edit Automation |
|---------|--------------------------------|----------------------|
| **Claude Code** | `.mcp.json`, `.claude/settings.json`, `CLAUDE.md` | Offline CLI (`repoquiver sync` / `node cli.ts sync`) or HTTP `PostToolUse` hook + rules |
| **Cursor** | `.cursor/mcp.json`, `.cursor/rules/repoquiver.mdc` | `alwaysApply: true` rule enforcing `sync_after_edit` |
| **Windsurf** | `.windsurf/mcp.json`, `.windsurfrules` | Workspace workflow rules + live auto-watch |
| **VS Code / Copilot** | `.vscode/mcp.json` (`servers`), `.github/copilot-instructions.md` | Agent instructions + live auto-watch |
| **Universal / Codex / Cline** | `AGENTS.md`, `.mcp.json` (stdio or HTTP `/mcp`) | Cross-harness spec + `GET /llms.txt` & `/.well-known/mcp.json` |

Full client setup details and manual snippets are in [SETUP.md](SETUP.md).

---

## MCP Interface Summary

Complete parameter tables, JSON-RPC wire examples, and REST endpoints are documented in [API.md](API.md).

### 40 MCP Tools

| Category | Tools |
|----------|-------|
| **Autonomous Lifecycle (2)** | `get_harness_brief`, `sync_after_edit` |
| **Architecture & Navigation (5)** | `get_repo_map`, `find_symbol`, `find_references`, `analyze_impact`, `review_changes` |
| **Search & Context Packing (6)** | `get_task_context`, `search_codebase`, `get_related_files`, `get_project_graph`, `get_file_context`, `index_project` |
| **Static Analysis (4)** | `analyze_code`, `semantic_search`, `get_code_summary`, `detect_patterns` |
| **Git Intelligence (9)** | `get_git_info`, `get_commits`, `get_file_history`, `get_git_blame`, `get_code_hotspots`, `search_commits`, `get_contributors`, `get_diff`, `get_changed_files` |
| **Sessions & Memory (5)** | `create_session`, `get_session`, `list_sessions`, `add_message`, `get_conversation_history` |
| **Token Optimization (3)** | `estimate_tokens`, `optimize_context`, `get_token_stats` |
| **Monorepo (2)** | `detect_monorepo`, `get_project_info` |
| **Cross-Project History (4)** | `list_projects`, `search_projects`, `register_project`, `get_project_activity` |

### 5 Live MCP Resources & 3 Autonomous Prompts

- **Resources**: `repoquiver://brief` (Go + Node), `repoquiver://repo-map` (Go + Node), `repoquiver://audit` (Node), `repoquiver://sync-history` (Node), `repoquiver://git-status` (Node).
- **Prompts** (Node HTTP/stdio): `autonomous-start`, `safe-change-workflow`, `post-edit-sync`.

---

## Supported Languages (16)

| Language | Extensions |
|----------|------------|
| **Go** | `.go` |
| **TypeScript** | `.ts`, `.tsx`, `.mts`, `.cts` |
| **JavaScript** | `.js`, `.jsx`, `.mjs`, `.cjs` |
| **Python** | `.py`, `.pyi` |
| **Rust** | `.rs` |
| **Java** | `.java` |
| **C / C++** | `.c`, `.h`, `.cpp`, `.cc`, `.cxx`, `.hpp`, `.hh`, `.hxx` |
| **C#** | `.cs` |
| **Ruby** | `.rb` |
| **PHP** | `.php` |
| **Kotlin** | `.kt`, `.kts` |
| **Swift** | `.swift` |
| **Protobuf** | `.proto` |
| **GraphQL** | `.graphql`, `.gql` |
| **SQL** | `.sql` |

Binary files, minified files (>400 bytes/line average), files >1 MiB, build artifacts (`node_modules`, `vendor`, `dist`, `build`, `target`, `__pycache__`), and `.gitignore` matches are skipped automatically.

---

## CLI & Configuration Reference

### Subcommands (Go & Node.js)

```bash
repoquiver init [--project <dir>] [--harness auto|all|claude|cursor|windsurf|vscode|universal] [--transport stdio-go|stdio-node|http] [--server-url <url>] [--json]
repoquiver serve [--project <dir>]        # Default when no subcommand is given
repoquiver sync [--project <dir>] [--files a,b] [--summary "..."] [--json]
repoquiver doctor [--project <dir>] [--json]
```

### Configuration Precedence

Flags > Environment variables > YAML config file (`--config`) > Defaults.

| Flag (Go) | Environment | Default | Description |
|-----------|-------------|---------|-------------|
| `--project` | `PROJECT_PATH` | `.` | Repository root to index |
| `--watch` | `WATCH` | `true` | Live filesystem watching (`--watch=false` or `WATCH=false` to disable) |
| `--refresh-interval` | `REFRESH_INTERVAL` | `2s` | Max staleness before query mtime/size rescans (`0` = every query, `off` = disable) |
| `--config` | `CONFIG_PATH` | — | Optional YAML config path |
| `--verbose` | `VERBOSE` | `false` | Verbose logs to `stderr` |
| — | `WORKERS` | CPU count | Parser workers (1–64, Go binary) |
| — | `HISTORY_DIR` | OS config dir | Shared cross-project history directory |
| — | `PORT` | `3000` | Port for Express workbench & HTTP `/mcp` |
| — | `REPOQUIVER_BIN` | — | Optional compiled Go binary path for hybrid runtime bridging |

---

## Documentation

| Document | Purpose |
|----------|---------|
| [llms.txt](llms.txt) | Machine-readable self-install and operating spec for AI coding agents |
| [SETUP.md](SETUP.md) | Automated & manual integration guide for all AI harnesses |
| [API.md](API.md) | Full reference for 40 MCP tools, 5 resources, 3 prompts, and HTTP/REST APIs |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Dual-runtime systems design, indexing, PageRank, and concurrency model |
| [BUILD.md](BUILD.md) | Building Go release binaries, Docker images, and the Node.js/React workbench |
| [DEMO.md](DEMO.md) | Real end-to-end autonomous engineering walkthroughs |
| [SECURITY.md](SECURITY.md) | Local-first privacy, workspace confinement, and disclosure policy |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development workflow, Go/Node parity rules, and PR checklist |
| [CHANGELOG.md](CHANGELOG.md) | Versioned release history |

## License

MIT — see [LICENSE](LICENSE).
